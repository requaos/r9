//! `R9QR1` enrollment parsing and first-contact certificate verification.
//!
//! A scanned QR is `r9enroll://v1/<base64url_nopad(R9QR1)>`.  The parser
//! accepts both the online ticket and the air-gapped offline bundle, and the
//! verifier drives the same `MeshCert::verify_chain` engine the servers use.

#![forbid(unsafe_code)]

use crypto::cert::{
    CertError, CertFlags, CrlChecker, DalekEd25519, InlineAuthorityDir, MESH_CERT_LEN,
    MESH_CERT_VERSION, MeshCert, VerifiedChainOutcome, hash_auth_domain,
};
use crypto::mac::{Blake3, blake3_keyed};
use crypto::noise_ik::node_id_from_pubkey;
use zeroize::Zeroizing;

/// The URI scheme prefix.
pub const R9_QR_URI_PREFIX: &str = "r9enroll://v1/";
/// The binary envelope magic.
pub const R9_QR_MAGIC: [u8; 5] = *b"R9QR1";
/// A one-time online ticket.
pub const QR_KIND_TICKET: u8 = 0x01;
/// A pre-signed air-gapped bundle.
pub const QR_KIND_OFFLINE_BUNDLE: u8 = 0x02;
/// `R9EB1` flag: the sub-authority certificate and key follow.
pub const BUNDLE_FLAG_HAS_SUBCA: u8 = 0x01;
/// `R9EB1` flag: the domain PSK follows, wrapped under the invite token.
pub const BUNDLE_FLAG_HAS_PSK: u8 = 0x02;
/// The label of the pad that wraps the domain PSK in a bundle.
pub const PSK_WRAP_LABEL: &[u8] = b"r9 enroll psk";

/// A parsed scan.
#[derive(Clone, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum QrEnrollmentInvite {
    /// Mode A: the phone claims a certificate from `enroll_endpoint`.
    OnlineTicket {
        domain: String,
        ca_kid: u16,
        ca_ed25519_pub: [u8; 32],
        edge_node_id: [u8; 16],
        edge_x25519_pub: [u8; 32],
        one_time_token: [u8; 32],
        edge_dial: String,
        enroll_endpoint: String,
        sas_digits: u32,
    },
    /// Mode B: the QR already carries both signed certificates.
    OfflineBundle {
        domain: String,
        ca_kid: u16,
        ca_ed25519_pub: [u8; 32],
        user_cert: MeshCert,
        edge_cert: MeshCert,
        edge_dial: String,
        sas_digits: u32,
        /// The domain PSK, when the authority put it in the QR.
        domain_psk: Option<[u8; 32]>,
    },
}

impl core::fmt::Debug for QrEnrollmentInvite {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::OnlineTicket {
                domain,
                ca_kid,
                ca_ed25519_pub,
                edge_node_id,
                edge_x25519_pub,
                one_time_token: _,
                edge_dial,
                enroll_endpoint,
                sas_digits,
            } => f
                .debug_struct("OnlineTicket")
                .field("domain", domain)
                .field("ca_kid", ca_kid)
                .field("ca_ed25519_pub", ca_ed25519_pub)
                .field("edge_node_id", edge_node_id)
                .field("edge_x25519_pub", edge_x25519_pub)
                .field("one_time_token", &"<redacted>")
                .field("edge_dial", edge_dial)
                .field("enroll_endpoint", enroll_endpoint)
                .field("sas_digits", sas_digits)
                .finish(),
            Self::OfflineBundle {
                domain,
                ca_kid,
                ca_ed25519_pub,
                user_cert,
                edge_cert,
                edge_dial,
                sas_digits,
                domain_psk,
            } => f
                .debug_struct("OfflineBundle")
                .field("domain", domain)
                .field("ca_kid", ca_kid)
                .field("ca_ed25519_pub", ca_ed25519_pub)
                .field("user_cert", user_cert)
                .field("edge_cert", edge_cert)
                .field("edge_dial", edge_dial)
                .field("sas_digits", sas_digits)
                .field("domain_psk", &domain_psk.as_ref().map(|_| "<redacted>"))
                .finish(),
        }
    }
}

impl QrEnrollmentInvite {
    /// The six-digit SAS shown on both screens.
    pub fn sas_digits(&self) -> u32 {
        match self {
            Self::OnlineTicket { sas_digits, .. } | Self::OfflineBundle { sas_digits, .. } => {
                *sas_digits
            }
        }
    }

    /// The auth domain.
    pub fn domain(&self) -> &str {
        match self {
            Self::OnlineTicket { domain, .. } | Self::OfflineBundle { domain, .. } => domain,
        }
    }

    /// The root authority key id.
    pub fn ca_kid(&self) -> u16 {
        match self {
            Self::OnlineTicket { ca_kid, .. } | Self::OfflineBundle { ca_kid, .. } => *ca_kid,
        }
    }

    /// The root authority Ed25519 public key.
    pub fn ca_ed25519_pub(&self) -> &[u8; 32] {
        match self {
            Self::OnlineTicket { ca_ed25519_pub, .. }
            | Self::OfflineBundle { ca_ed25519_pub, .. } => ca_ed25519_pub,
        }
    }

    /// The entry gateway's dial string.
    pub fn edge_dial(&self) -> &str {
        match self {
            Self::OnlineTicket { edge_dial, .. } | Self::OfflineBundle { edge_dial, .. } => {
                edge_dial
            }
        }
    }
}

/// A refusal from the enrollment wire or its certificate chain.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum QrError {
    /// The URI does not start with [`R9_QR_URI_PREFIX`].
    BadUriScheme,
    /// The envelope magic is not [`R9_QR_MAGIC`].
    BadMagic,
    /// A fixed field or length-prefixed string is short.
    Truncated,
    /// A length prefix exceeds its allowed range or leaves bytes over.
    BadLength,
    /// A field is not UTF-8.
    BadUtf8,
    /// The kind byte is neither ticket nor offline bundle.
    UnsupportedKind,
    /// The ticket's `edge_node_id` is not derived from its X25519 key.
    EdgeNodeIdMismatch,
    /// The QR and the bundle name different root authorities.
    RootAuthorityMismatch,
    /// A certificate chain was refused.
    Cert(CertError),
}

impl From<CertError> for QrError {
    fn from(e: CertError) -> Self {
        Self::Cert(e)
    }
}

/// Parse `r9enroll://v1/<base64url_nopad(R9QR1)>`.
pub fn parse_qr_uri(uri: &str) -> Result<QrEnrollmentInvite, QrError> {
    let encoded = uri.trim().strip_prefix(R9_QR_URI_PREFIX).ok_or(QrError::BadUriScheme)?;
    let raw = Zeroizing::new(decode_base64url_nopad(encoded)?);
    if raw.len() < 6 || raw[0..5] != R9_QR_MAGIC {
        return Err(QrError::BadMagic);
    }
    if raw.len() < 41 {
        return Err(QrError::Truncated);
    }
    let kind = raw[5];
    let ca_kid = u16::from_le_bytes([raw[6], raw[7]]);
    let mut ca_ed25519_pub = [0u8; 32];
    ca_ed25519_pub.copy_from_slice(&raw[8..40]);
    let (domain, cursor) = read_lp_str(&raw[..], 40)?;
    let sas_digits = compute_six_digit_sas(&raw[..]);

    match kind {
        QR_KIND_TICKET => {
            let mut cursor = cursor;
            let mut edge_node_id = [0u8; 16];
            edge_node_id.copy_from_slice(take(&raw[..], &mut cursor, 16)?);
            let mut edge_x25519_pub = [0u8; 32];
            edge_x25519_pub.copy_from_slice(take(&raw[..], &mut cursor, 32)?);
            if node_id_from_pubkey(&edge_x25519_pub) != edge_node_id {
                return Err(QrError::EdgeNodeIdMismatch);
            }
            let mut one_time_token = [0u8; 32];
            one_time_token.copy_from_slice(take(&raw[..], &mut cursor, 32)?);
            let (edge_dial, next) = read_lp_str(&raw[..], cursor)?;
            let (enroll_endpoint, end) = read_lp_str(&raw[..], next)?;
            if end != raw.len() {
                return Err(QrError::BadLength);
            }
            Ok(QrEnrollmentInvite::OnlineTicket {
                domain: domain.to_string(),
                ca_kid,
                ca_ed25519_pub,
                edge_node_id,
                edge_x25519_pub,
                one_time_token,
                edge_dial: edge_dial.to_string(),
                enroll_endpoint: enroll_endpoint.to_string(),
                sas_digits,
            })
        }
        QR_KIND_OFFLINE_BUNDLE => {
            let mut cursor = cursor;
            let mut user_cert = [0u8; MESH_CERT_LEN];
            user_cert.copy_from_slice(take(&raw[..], &mut cursor, MESH_CERT_LEN)?);
            let mut edge_cert = [0u8; MESH_CERT_LEN];
            edge_cert.copy_from_slice(take(&raw[..], &mut cursor, MESH_CERT_LEN)?);
            let (edge_dial, end) = read_lp_str(&raw[..], cursor)?;
            let domain_psk = match raw.len() - end {
                0 => None,
                32 => {
                    let mut psk = [0u8; 32];
                    psk.copy_from_slice(&raw[end..]);
                    Some(psk)
                }
                _ => return Err(QrError::BadLength),
            };
            let user_cert = MeshCert::from_bytes(&user_cert)?;
            let edge_cert = MeshCert::from_bytes(&edge_cert)?;
            if user_cert.version != MESH_CERT_VERSION
                || (user_cert.cert_flags & (CertFlags::NODE | CertFlags::USER))
                    != (CertFlags::NODE | CertFlags::USER)
            {
                return Err(QrError::Cert(CertError::MissingRequiredRole(
                    CertFlags::NODE | CertFlags::USER,
                )));
            }
            if edge_cert.version != MESH_CERT_VERSION
                || (edge_cert.cert_flags & CertFlags::NODE) == 0
            {
                return Err(QrError::Cert(CertError::MissingRequiredRole(CertFlags::NODE)));
            }
            Ok(QrEnrollmentInvite::OfflineBundle {
                domain: domain.to_string(),
                ca_kid,
                ca_ed25519_pub,
                user_cert,
                edge_cert,
                edge_dial: edge_dial.to_string(),
                sas_digits,
                domain_psk,
            })
        }
        _ => Err(QrError::UnsupportedKind),
    }
}

/// The 64-byte `(pub || Keyed_BLAKE3(token, pub))` claim body.
pub fn build_ticket_claim_body(
    one_time_token: &[u8; 32],
    phone_static_x25519_pub: &[u8; 32],
) -> [u8; 64] {
    let mac = blake3_keyed(one_time_token, phone_static_x25519_pub);
    let mut out = [0u8; 64];
    out[..32].copy_from_slice(phone_static_x25519_pub);
    out[32..].copy_from_slice(&mac);
    out
}

/// The 80-byte request `enrollsrv` reads from `/mnt/enroll/claim`.
pub fn build_claim_request(
    one_time_token: &[u8; 32],
    phone_static_x25519_pub: &[u8; 32],
) -> [u8; 80] {
    let mut id = Blake3::new();
    id.update(b"r9 invite id");
    id.update(one_time_token);
    let digest = id.finalize();
    let mut out = [0u8; 80];
    out[..16].copy_from_slice(&digest[..16]);
    out[16..].copy_from_slice(&build_ticket_claim_body(one_time_token, phone_static_x25519_pub));
    out
}

/// `Keyed_BLAKE3(("r9 qr sas" padded to 32 bytes), payload) mod 1_000_000`.
pub fn compute_six_digit_sas(payload: &[u8]) -> u32 {
    let mut key = [0u8; 32];
    key[..9].copy_from_slice(b"r9 qr sas");
    let digest = blake3_keyed(&key, payload);
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000
}

/// The pad a bundle's domain PSK is XORed with:
/// `Keyed_BLAKE3(one_time_token, "r9 enroll psk" || static_x25519_pub)`, so
/// only the invite's holder can read it, and only for the key it claimed.
pub fn psk_wrap_pad(one_time_token: &[u8; 32], static_x25519_pub: &[u8; 32]) -> [u8; 32] {
    let mut msg = [0u8; 13 + 32];
    msg[..PSK_WRAP_LABEL.len()].copy_from_slice(PSK_WRAP_LABEL);
    msg[PSK_WRAP_LABEL.len()..].copy_from_slice(static_x25519_pub);
    blake3_keyed(one_time_token, &msg)
}

/// XOR a domain PSK with [`psk_wrap_pad`]; it both wraps and unwraps.
pub fn wrap_psk(psk: &[u8; 32], one_time_token: &[u8; 32], pub_key: &[u8; 32]) -> [u8; 32] {
    let pad = psk_wrap_pad(one_time_token, pub_key);
    let mut out = [0u8; 32];
    for (o, (a, b)) in out.iter_mut().zip(psk.iter().zip(pad.iter())) {
        *o = a ^ b;
    }
    out
}

/// The `R9EB1` response: 500 bytes, +32 with a sub-authority (its signing
/// key), +32 with the wrapped domain PSK, in that order.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct EnrollBundle {
    pub has_subca: bool,
    pub ca_kid: u16,
    pub current_epoch: u16,
    pub pop_ttl_secs: u16,
    pub ca_ed25519_pub: [u8; 32],
    pub user_cert: MeshCert,
    pub subca_cert: MeshCert,
    pub subca_ed25519_pub: [u8; 32],
    pub edge_cert: MeshCert,
    /// The domain PSK under [`wrap_psk`], when the authority sends one.
    pub wrapped_psk: Option<[u8; 32]>,
}

impl EnrollBundle {
    /// Decode a 500-byte flat or 532-byte delegated bundle.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, QrError> {
        if buf.len() < 6 || buf[0..5] != *b"R9EB1" {
            return Err(QrError::BadMagic);
        }
        if buf[5] & !(BUNDLE_FLAG_HAS_SUBCA | BUNDLE_FLAG_HAS_PSK) != 0 {
            return Err(QrError::UnsupportedKind);
        }
        let has_subca = (buf[5] & BUNDLE_FLAG_HAS_SUBCA) != 0;
        let has_psk = (buf[5] & BUNDLE_FLAG_HAS_PSK) != 0;
        let psk_at = if has_subca { 532 } else { 500 };
        let expected = psk_at + if has_psk { 32 } else { 0 };
        if buf.len() != expected {
            return Err(QrError::Truncated);
        }
        let ca_kid = u16::from_le_bytes([buf[6], buf[7]]);
        let current_epoch = u16::from_le_bytes([buf[8], buf[9]]);
        let pop_ttl_secs = u16::from_le_bytes([buf[10], buf[11]]);
        let mut ca_ed25519_pub = [0u8; 32];
        ca_ed25519_pub.copy_from_slice(&buf[12..44]);
        let user_cert = MeshCert::from_bytes(&buf[44..196])?;
        let subca_cert =
            if has_subca { MeshCert::from_bytes(&buf[196..348])? } else { MeshCert::empty() };
        let edge_cert = MeshCert::from_bytes(&buf[348..500])?;
        let mut subca_ed25519_pub = [0u8; 32];
        if has_subca {
            subca_ed25519_pub.copy_from_slice(&buf[500..532]);
        }
        let wrapped_psk = has_psk.then(|| {
            let mut psk = [0u8; 32];
            psk.copy_from_slice(&buf[psk_at..psk_at + 32]);
            psk
        });
        Ok(Self {
            has_subca,
            ca_kid,
            current_epoch,
            pop_ttl_secs,
            ca_ed25519_pub,
            user_cert,
            subca_cert,
            subca_ed25519_pub,
            edge_cert,
            wrapped_psk,
        })
    }

    /// Encode the bundle.
    pub fn to_bytes(&self) -> Vec<u8> {
        let psk_at = if self.has_subca { 532 } else { 500 };
        let mut out = vec![0u8; psk_at + if self.wrapped_psk.is_some() { 32 } else { 0 }];
        out[0..5].copy_from_slice(b"R9EB1");
        out[5] = if self.has_subca { BUNDLE_FLAG_HAS_SUBCA } else { 0 }
            | if self.wrapped_psk.is_some() { BUNDLE_FLAG_HAS_PSK } else { 0 };
        out[6..8].copy_from_slice(&self.ca_kid.to_le_bytes());
        out[8..10].copy_from_slice(&self.current_epoch.to_le_bytes());
        out[10..12].copy_from_slice(&self.pop_ttl_secs.to_le_bytes());
        out[12..44].copy_from_slice(&self.ca_ed25519_pub);
        out[44..196].copy_from_slice(&self.user_cert.to_bytes());
        out[196..348].copy_from_slice(&self.subca_cert.to_bytes());
        out[348..500].copy_from_slice(&self.edge_cert.to_bytes());
        if self.has_subca {
            out[500..532].copy_from_slice(&self.subca_ed25519_pub);
        }
        if let Some(psk) = &self.wrapped_psk {
            out[psk_at..].copy_from_slice(psk);
        }
        out
    }
}

/// What a verified bundle yields to the session layer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEnrollment {
    pub user_cert: MeshCert,
    pub edge_cert: MeshCert,
    pub user: VerifiedChainOutcome,
    pub edge: VerifiedChainOutcome,
}

/// Verify both certificates in a bundle against the QR trust anchor.
pub fn verify_enroll_bundle(
    bundle: &EnrollBundle,
    domain: &str,
    expected_ca_kid: u16,
    expected_ca_pub: &[u8; 32],
    crl: &impl CrlChecker,
    current_epoch: u16,
    expected_peer_pub: Option<&[u8; 32]>,
) -> Result<VerifiedEnrollment, QrError> {
    verify_enroll_bundle_as(
        bundle,
        domain,
        expected_ca_kid,
        expected_ca_pub,
        crl,
        current_epoch,
        expected_peer_pub,
        CertFlags::NODE | CertFlags::USER,
    )
}

/// [`verify_enroll_bundle`] with the leaf roles to require: `NODE | USER`
/// for a person, `NODE` for a machine.
#[allow(clippy::too_many_arguments)]
pub fn verify_enroll_bundle_as(
    bundle: &EnrollBundle,
    domain: &str,
    expected_ca_kid: u16,
    expected_ca_pub: &[u8; 32],
    crl: &impl CrlChecker,
    current_epoch: u16,
    expected_peer_pub: Option<&[u8; 32]>,
    leaf_roles: u8,
) -> Result<VerifiedEnrollment, QrError> {
    if bundle.ca_kid != expected_ca_kid || bundle.ca_ed25519_pub != *expected_ca_pub {
        return Err(QrError::RootAuthorityMismatch);
    }
    let delegated = if bundle.has_subca {
        Some((bundle.user_cert.issuer_key_id(), bundle.subca_cert, bundle.subca_ed25519_pub))
    } else {
        None
    };
    let dir = InlineAuthorityDir {
        root_kid: expected_ca_kid,
        root_ed25519_pub: *expected_ca_pub,
        delegated,
    };
    let domain_hash = hash_auth_domain(domain);
    let user = bundle.user_cert.verify_chain(
        &DalekEd25519,
        crl,
        &dir,
        &domain_hash,
        leaf_roles,
        current_epoch,
        expected_peer_pub,
    )?;
    let edge = bundle.edge_cert.verify_chain(
        &DalekEd25519,
        crl,
        &dir,
        &domain_hash,
        CertFlags::NODE,
        current_epoch,
        None,
    )?;
    Ok(VerifiedEnrollment { user_cert: bundle.user_cert, edge_cert: bundle.edge_cert, user, edge })
}

/// Verify an offline QR's two certificates against its own trust anchor.
pub fn verify_offline_invite(
    invite: &QrEnrollmentInvite,
    crl: &impl CrlChecker,
    current_epoch: u16,
) -> Result<VerifiedEnrollment, QrError> {
    let QrEnrollmentInvite::OfflineBundle {
        ca_kid,
        ca_ed25519_pub,
        user_cert,
        edge_cert,
        domain,
        ..
    } = invite
    else {
        return Err(QrError::UnsupportedKind);
    };
    let dir = InlineAuthorityDir {
        root_kid: *ca_kid,
        root_ed25519_pub: *ca_ed25519_pub,
        delegated: None,
    };
    let domain_hash = hash_auth_domain(domain);
    let user = user_cert.verify_chain(
        &DalekEd25519,
        crl,
        &dir,
        &domain_hash,
        CertFlags::NODE | CertFlags::USER,
        current_epoch,
        None,
    )?;
    let edge = edge_cert.verify_chain(
        &DalekEd25519,
        crl,
        &dir,
        &domain_hash,
        CertFlags::NODE,
        current_epoch,
        None,
    )?;
    Ok(VerifiedEnrollment { user_cert: *user_cert, edge_cert: *edge_cert, user, edge })
}

fn take<'a>(buf: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8], QrError> {
    let end = cursor.checked_add(len).ok_or(QrError::Truncated)?;
    let slice = buf.get(*cursor..end).ok_or(QrError::Truncated)?;
    *cursor = end;
    Ok(slice)
}

fn read_lp_str(buf: &[u8], pos: usize) -> Result<(&str, usize), QrError> {
    let len = *buf.get(pos).ok_or(QrError::Truncated)? as usize;
    if len == 0 || len > 255 {
        return Err(QrError::BadLength);
    }
    let end = pos.checked_add(1 + len).ok_or(QrError::Truncated)?;
    let bytes = buf.get(pos + 1..end).ok_or(QrError::Truncated)?;
    let text = core::str::from_utf8(bytes).map_err(|_| QrError::BadUtf8)?;
    Ok((text, end))
}

fn decode_base64url_nopad(input: &str) -> Result<Vec<u8>, QrError> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4 + 1);
    let mut acc = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err(QrError::BadUtf8),
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{Ed25519Signer, NoRevocations};
    use crypto::noise_ik::{Dh25519, X25519};

    const ROOT_SEED: [u8; 32] = [0x11; 32];
    const SUB_SEED: [u8; 32] = [0x51; 32];
    const DOMAIN: &str = "lab.r9";

    fn root_pub() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&ROOT_SEED)
    }

    fn x25519(seed: u8) -> [u8; 32] {
        X25519.pubkey_from_secret(&[seed; 32])
    }

    #[allow(clippy::too_many_arguments)]
    fn mint(
        signer_seed: &[u8; 32],
        issuer_kid: u16,
        serial: u32,
        uid: u32,
        flags: u8,
        groups: u64,
        subject: [u8; 32],
        binding: Option<&[u8; 32]>,
    ) -> MeshCert {
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = issuer_kid.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = groups.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOMAIN);
        cert.node_id = match binding {
            Some(pubkey) => crypto::cert::authority_binding_id(&subject, pubkey),
            None => node_id_from_pubkey(&subject),
        };
        cert.static_x25519_pub = subject;
        cert.sign_in_place(&DalekEd25519, signer_seed);
        cert
    }

    fn b64(data: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let n = (u32::from(chunk[0]) << 16)
                | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
                | u32::from(*chunk.get(2).unwrap_or(&0));
            out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(n & 0x3F) as usize] as char);
            }
        }
        out
    }

    fn push_str(out: &mut Vec<u8>, s: &str) {
        out.push(s.len() as u8);
        out.extend_from_slice(s.as_bytes());
    }

    fn ticket_uri(token: &[u8; 32], edge_x: &[u8; 32]) -> String {
        let mut raw = Vec::new();
        raw.extend_from_slice(&R9_QR_MAGIC);
        raw.push(QR_KIND_TICKET);
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&root_pub());
        push_str(&mut raw, DOMAIN);
        raw.extend_from_slice(&node_id_from_pubkey(edge_x));
        raw.extend_from_slice(edge_x);
        raw.extend_from_slice(token);
        push_str(&mut raw, "tcp!10.0.0.1!564");
        push_str(&mut raw, "https://enroll.lab.r9/v1/claim");
        format!("{R9_QR_URI_PREFIX}{}", b64(&raw))
    }

    fn offline_uri(user: &MeshCert, edge: &MeshCert) -> String {
        let mut raw = Vec::new();
        raw.extend_from_slice(&R9_QR_MAGIC);
        raw.push(QR_KIND_OFFLINE_BUNDLE);
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&root_pub());
        push_str(&mut raw, DOMAIN);
        raw.extend_from_slice(&user.to_bytes());
        raw.extend_from_slice(&edge.to_bytes());
        push_str(&mut raw, "tcp!10.9.0.1!564");
        format!("{R9_QR_URI_PREFIX}{}", b64(&raw))
    }

    #[test]
    fn ticket_round_trips_and_builds_the_claim_request() {
        let token = [0xA5; 32];
        let edge_x = x25519(0x31);
        let uri = ticket_uri(&token, &edge_x);
        let invite = parse_qr_uri(&uri).expect("parse");
        assert_eq!(invite.domain(), DOMAIN);
        assert_eq!(invite.ca_kid(), 1);
        assert_eq!(invite.edge_dial(), "tcp!10.0.0.1!564");
        assert_eq!(
            invite.sas_digits(),
            compute_six_digit_sas(
                &decode_base64url_nopad(uri.strip_prefix(R9_QR_URI_PREFIX).unwrap()).unwrap()
            )
        );
        let QrEnrollmentInvite::OnlineTicket {
            edge_node_id,
            edge_x25519_pub,
            one_time_token,
            enroll_endpoint,
            ..
        } = invite
        else {
            panic!("ticket")
        };
        assert_eq!(edge_node_id, node_id_from_pubkey(&edge_x));
        assert_eq!(edge_x25519_pub, edge_x);
        assert_eq!(one_time_token, token);
        assert_eq!(enroll_endpoint, "https://enroll.lab.r9/v1/claim");

        let peer = x25519(0x42);
        let request = build_claim_request(&token, &peer);
        assert_eq!(&request[16..48], &peer);
        assert_eq!(&request[48..80], &blake3_keyed(&token, &peer));
        let mut id = Blake3::new();
        id.update(b"r9 invite id");
        id.update(&token);
        let digest = id.finalize();
        assert_eq!(&request[..16], &digest[..16]);
    }

    #[test]
    fn offline_bundle_round_trips_and_verifies() {
        let user = mint(
            &ROOT_SEED,
            1,
            7,
            1001,
            CertFlags::NODE | CertFlags::USER,
            0x05,
            x25519(0x41),
            None,
        );
        let edge = mint(&ROOT_SEED, 1, 8, 0, CertFlags::NODE, 0, x25519(0x42), None);
        let invite = parse_qr_uri(&offline_uri(&user, &edge)).expect("parse");
        let verified = verify_offline_invite(&invite, &NoRevocations, 2).expect("verify");
        assert_eq!(verified.user_cert, user);
        assert_eq!(verified.edge_cert, edge);
        assert_eq!(verified.user.chain_depth, 1);

        let mut tampered = invite.clone();
        if let QrEnrollmentInvite::OfflineBundle { user_cert, .. } = &mut tampered {
            user_cert.signature[0] ^= 1;
        }
        assert_eq!(
            verify_offline_invite(&tampered, &NoRevocations, 2),
            Err(QrError::Cert(CertError::SignatureInvalid))
        );
    }

    #[test]
    fn delegated_bundle_verifies_the_chain() {
        let sub_pub = DalekEd25519.pubkey_from_seed(&SUB_SEED);
        let subca = mint(
            &ROOT_SEED,
            1,
            502,
            502,
            CertFlags::USER | CertFlags::AUTHORITY,
            0x0010,
            x25519(0x52),
            Some(&sub_pub),
        );
        let user = mint(
            &SUB_SEED,
            502,
            1001,
            1001,
            CertFlags::NODE | CertFlags::USER,
            0x0010,
            x25519(0x41),
            None,
        );
        let edge = mint(&ROOT_SEED, 1, 8, 0, CertFlags::NODE, 0, x25519(0x42), None);
        let bundle = EnrollBundle {
            has_subca: true,
            ca_kid: 1,
            current_epoch: 1,
            pop_ttl_secs: 120,
            ca_ed25519_pub: root_pub(),
            user_cert: user,
            subca_cert: subca,
            subca_ed25519_pub: sub_pub,
            edge_cert: edge,
            wrapped_psk: None,
        };
        let bytes = bundle.to_bytes();
        assert_eq!(bytes.len(), 532);
        let decoded = EnrollBundle::from_bytes(&bytes).expect("bundle");
        let verified = verify_enroll_bundle(
            &decoded,
            DOMAIN,
            1,
            &root_pub(),
            &NoRevocations,
            2,
            Some(&x25519(0x41)),
        )
        .expect("verified");
        assert_eq!(verified.user.delegated_parent_serial, 502);
        assert_eq!(verified.user.chain_depth, 2);

        assert_eq!(
            verify_enroll_bundle(&decoded, DOMAIN, 1, &[0x99; 32], &NoRevocations, 2, None),
            Err(QrError::RootAuthorityMismatch)
        );
    }

    #[test]
    fn bad_edges_are_refused() {
        let token = [0xA5; 32];
        let edge_x = x25519(0x31);
        let uri = ticket_uri(&token, &edge_x);
        assert_eq!(
            parse_qr_uri(&uri.replacen("r9enroll", "r9enrol", 1)),
            Err(QrError::BadUriScheme)
        );
        let mut raw = decode_base64url_nopad(uri.strip_prefix(R9_QR_URI_PREFIX).unwrap()).unwrap();
        raw[5] = 0x7F;
        let bad = format!("{R9_QR_URI_PREFIX}{}", b64(&raw));
        assert_eq!(parse_qr_uri(&bad), Err(QrError::UnsupportedKind));
        let short = format!("{R9_QR_URI_PREFIX}{}", b64(&raw[..20]));
        assert_eq!(parse_qr_uri(&short), Err(QrError::Truncated), "no out-of-bounds read");
    }

    #[test]
    fn debug_redacts_enrollment_secrets() {
        let token = [0xA5; 32];
        let ticket = parse_qr_uri(&ticket_uri(&token, &x25519(0x31))).unwrap();
        let debug = format!("{ticket:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("165, 165"));

        let edge = mint(&ROOT_SEED, 1, 8, 0, CertFlags::NODE, 0, x25519(0x42), None);
        let user = mint(
            &ROOT_SEED,
            1,
            7,
            1001,
            CertFlags::NODE | CertFlags::USER,
            0x05,
            x25519(0x41),
            None,
        );
        let psk = [0x41; 32];
        let mut raw = Vec::new();
        raw.extend_from_slice(&R9_QR_MAGIC);
        raw.push(QR_KIND_OFFLINE_BUNDLE);
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&root_pub());
        push_str(&mut raw, DOMAIN);
        raw.extend_from_slice(&user.to_bytes());
        raw.extend_from_slice(&edge.to_bytes());
        push_str(&mut raw, "tcp!10.9.0.1!17010");
        raw.extend_from_slice(&psk);
        let uri = format!("{R9_QR_URI_PREFIX}{}", b64(&raw));
        let invite = parse_qr_uri(&uri).expect("parse");
        assert!(matches!(invite, QrEnrollmentInvite::OfflineBundle { domain_psk: Some(_), .. }));
        let debug = format!("{invite:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("65, 65"));
    }

    #[test]
    fn a_wrapped_psk_rides_after_the_subca_and_only_the_token_opens_it() {
        let edge = mint(&ROOT_SEED, 1, 8, 0, CertFlags::NODE, 0, x25519(0x42), None);
        let user = mint(&ROOT_SEED, 1, 7, 1001, CertFlags::NODE, 0, x25519(0x41), None);
        let token = [0xA5; 32];
        let psk = [0x41; 32];
        let wrapped = wrap_psk(&psk, &token, &x25519(0x41));
        assert_ne!(wrapped, psk);
        let bundle = EnrollBundle {
            has_subca: false,
            ca_kid: 1,
            current_epoch: 1,
            pop_ttl_secs: 120,
            ca_ed25519_pub: root_pub(),
            user_cert: user,
            subca_cert: MeshCert::empty(),
            subca_ed25519_pub: [0; 32],
            edge_cert: edge,
            wrapped_psk: Some(wrapped),
        };
        let bytes = bundle.to_bytes();
        assert_eq!((bytes.len(), bytes[5]), (532, BUNDLE_FLAG_HAS_PSK));
        let back = EnrollBundle::from_bytes(&bytes).expect("decode");
        assert_eq!(back, bundle);
        assert_eq!(wrap_psk(&back.wrapped_psk.unwrap(), &token, &x25519(0x41)), psk);
        assert_ne!(wrap_psk(&back.wrapped_psk.unwrap(), &[0xA6; 32], &x25519(0x41)), psk);
        let node = verify_enroll_bundle_as(
            &back,
            DOMAIN,
            1,
            &root_pub(),
            &NoRevocations,
            2,
            Some(&x25519(0x41)),
            CertFlags::NODE,
        );
        assert!(node.is_ok(), "{node:?}");
        assert!(
            verify_enroll_bundle(&back, DOMAIN, 1, &root_pub(), &NoRevocations, 2, None).is_err()
        );
    }
}
