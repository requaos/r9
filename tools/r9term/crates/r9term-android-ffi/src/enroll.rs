//! Enrollment: phone key generation, `R9QR1` claim bodies, and `R9EB1`
//! bundle verification.  Everything here is pure host-testable Rust.

use crypto::cert::{CertFlags, CrlChecker, InlineAuthorityDir, MeshCert, NoRevocations};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use r9term_proto::qr_enroll::{
    self, EnrollBundle, QrEnrollmentInvite, QrError, build_claim_request, parse_qr_uri,
};
use zeroize::Zeroizing;

/// A freshly generated domain-scoped X25519 identity.
pub struct DomainKeypair {
    private: Zeroizing<[u8; 32]>,
    public: [u8; 32],
}

impl DomainKeypair {
    /// The public key.
    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }

    /// The 64-byte `private || public` wire blob the JVM seals in Keystore.
    ///
    /// The caller must zero the returned buffer after handing it to Kotlin.
    pub fn to_wire(&self) -> Zeroizing<[u8; 64]> {
        let mut out = Zeroizing::new([0u8; 64]);
        out[..32].copy_from_slice(&*self.private);
        out[32..].copy_from_slice(&self.public);
        out
    }
}

/// An enrollment refusal.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum EnrollError {
    /// The QR or its certificates were refused.
    Qr(QrError),
    /// The platform RNG failed.
    Random,
    /// An online claim needs a 32-byte public key.
    BadPublicKey,
}

impl From<QrError> for EnrollError {
    fn from(error: QrError) -> Self {
        Self::Qr(error)
    }
}

/// Generate a fresh domain-unique X25519 identity.
pub fn generate_domain_keypair() -> Result<DomainKeypair, EnrollError> {
    let private = Zeroizing::new(random_32()?);
    let public = X25519.pubkey_from_secret(&private);
    Ok(DomainKeypair { private, public })
}

fn random_32() -> Result<[u8; 32], EnrollError> {
    let mut out = [0u8; 32];
    getrandom::fill(&mut out).map_err(|_| EnrollError::Random)?;
    Ok(out)
}

/// A JSON enrollment preview for the Compose confirmation card.
pub fn preview_json(uri: &str) -> Result<String, EnrollError> {
    let invite = parse_qr_uri(uri)?;
    let mut out = String::with_capacity(512);
    out.push('{');
    out.push_str("\"kind\":\"");
    out.push_str(match &invite {
        QrEnrollmentInvite::OnlineTicket { .. } => "online-ticket",
        QrEnrollmentInvite::OfflineBundle { .. } => "offline-bundle",
    });
    out.push_str("\",\"domain\":");
    push_json_string(&mut out, invite.domain());
    out.push_str(",\"ca_kid\":");
    out.push_str(&invite.ca_kid().to_string());
    out.push_str(",\"ca_ed25519_pub\":\"");
    out.push_str(&hex(invite.ca_ed25519_pub()));
    out.push_str("\",\"edge_dial\":");
    push_json_string(&mut out, invite.edge_dial());
    out.push_str(",\"sas\":");
    out.push_str(&invite.sas_digits().to_string());
    if let QrEnrollmentInvite::OnlineTicket { enroll_endpoint, .. } = &invite {
        out.push_str(",\"enroll_endpoint\":");
        push_json_string(&mut out, enroll_endpoint);
    }
    out.push('}');
    Ok(out)
}

/// Build the 80-byte `/mnt/enroll/claim` request for an online ticket.
///
/// The returned endpoint is the QR's length-prefixed enrollment URL.
pub fn build_claim(
    uri: &str,
    phone_static_x25519_pub: &[u8; 32],
) -> Result<(String, [u8; 80]), EnrollError> {
    let invite = parse_qr_uri(uri)?;
    let QrEnrollmentInvite::OnlineTicket { one_time_token, enroll_endpoint, .. } = invite else {
        return Err(EnrollError::Qr(QrError::UnsupportedKind));
    };
    Ok((enroll_endpoint, build_claim_request(&one_time_token, phone_static_x25519_pub)))
}

/// Verify an `R9EB1` response against the QR's pinned root authority.
pub fn verify_bundle_json(
    uri: &str,
    bundle_bytes: &[u8],
    current_epoch: u16,
) -> Result<String, EnrollError> {
    verify_bundle_with(uri, bundle_bytes, current_epoch, &NoRevocations)
}

/// Verify an air-gapped `QR_KIND_OFFLINE_BUNDLE` against its own anchor.
pub fn verify_offline_json(uri: &str, current_epoch: u16) -> Result<String, EnrollError> {
    verify_offline_with(uri, current_epoch, &NoRevocations)
}

/// Verify an online bundle with an explicit CRL.
pub fn verify_bundle_with(
    uri: &str,
    bundle_bytes: &[u8],
    current_epoch: u16,
    crl: &impl CrlChecker,
) -> Result<String, EnrollError> {
    let invite = parse_qr_uri(uri)?;
    let bundle = EnrollBundle::from_bytes(bundle_bytes)?;
    let verified = qr_enroll::verify_enroll_bundle(
        &bundle,
        invite.domain(),
        invite.ca_kid(),
        invite.ca_ed25519_pub(),
        crl,
        current_epoch,
        None,
    )?;
    Ok(verified_json(invite.domain(), invite.sas_digits(), &verified))
}

/// Verify an offline QR with an explicit CRL.
pub fn verify_offline_with(
    uri: &str,
    current_epoch: u16,
    crl: &impl CrlChecker,
) -> Result<String, EnrollError> {
    let invite = parse_qr_uri(uri)?;
    let verified = qr_enroll::verify_offline_invite(&invite, crl, current_epoch)?;
    Ok(verified_json(invite.domain(), invite.sas_digits(), &verified))
}

fn verified_json(domain: &str, sas: u32, verified: &qr_enroll::VerifiedEnrollment) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("{\"domain\":");
    push_json_string(&mut out, domain);
    out.push_str(",\"sas\":");
    out.push_str(&sas.to_string());
    out.push_str(",\"uid\":");
    out.push_str(&verified.user.principal_uid.to_string());
    out.push_str(",\"serial\":");
    out.push_str(&verified.user.leaf_serial.to_string());
    out.push_str(",\"groups\":");
    out.push_str(&verified.user.effective_groups_mask.to_string());
    out.push_str(",\"user_cert\":\"");
    out.push_str(&hex(&verified.user_cert.to_bytes()));
    out.push_str("\",\"edge_cert\":\"");
    out.push_str(&hex(&verified.edge_cert.to_bytes()));
    out.push_str("\"}");
    out
}

/// The node id a public key derives, exposed for JNI previews.
pub fn node_id(pubkey: &[u8; 32]) -> [u8; 16] {
    node_id_from_pubkey(pubkey)
}

/// The certificate role bits an enrolled terminal needs.
pub const ENROLLED_ROLES: u8 = CertFlags::NODE | CertFlags::USER;

/// The trust directory an enrolled QR pins.
pub fn trust_dir(invite: &QrEnrollmentInvite) -> InlineAuthorityDir {
    InlineAuthorityDir {
        root_kid: invite.ca_kid(),
        root_ed25519_pub: *invite.ca_ed25519_pub(),
        delegated: None,
    }
}

/// A `MeshCert` from 152 wire bytes.
pub fn cert_from_bytes(bytes: &[u8]) -> Result<MeshCert, EnrollError> {
    MeshCert::from_bytes(bytes).map_err(|error| EnrollError::Qr(QrError::Cert(error)))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{DalekEd25519, Ed25519Signer, hash_auth_domain};
    use r9term_proto::qr_enroll::R9_QR_URI_PREFIX;

    const ROOT_SEED: [u8; 32] = [0x11; 32];
    const DOMAIN: &str = "lab.r9";

    fn root_pub() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&ROOT_SEED)
    }

    fn x25519(seed: u8) -> [u8; 32] {
        X25519.pubkey_from_secret(&[seed; 32])
    }

    fn mint(serial: u32, uid: u32, flags: u8, groups: u64, subject: [u8; 32]) -> MeshCert {
        let mut cert = MeshCert::empty();
        cert.version = crypto::cert::MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = groups.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOMAIN);
        cert.node_id = node_id_from_pubkey(&subject);
        cert.static_x25519_pub = subject;
        cert.sign_in_place(&DalekEd25519, &ROOT_SEED);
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

    fn lp(out: &mut Vec<u8>, text: &str) {
        out.push(text.len() as u8);
        out.extend_from_slice(text.as_bytes());
    }

    fn ticket_uri(token: &[u8; 32]) -> String {
        let edge = x25519(0x31);
        let mut raw = Vec::new();
        raw.extend_from_slice(b"R9QR1");
        raw.push(0x01);
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&root_pub());
        lp(&mut raw, DOMAIN);
        raw.extend_from_slice(&node_id_from_pubkey(&edge));
        raw.extend_from_slice(&edge);
        raw.extend_from_slice(token);
        lp(&mut raw, "tcp!10.0.0.1!564");
        lp(&mut raw, "https://enroll.lab.r9/v1/claim");
        format!("{R9_QR_URI_PREFIX}{}", b64(&raw))
    }

    #[test]
    fn generated_identity_is_a_valid_x25519_pair_and_wire_blob() {
        let key = generate_domain_keypair().expect("rng");
        let wire = key.to_wire();
        assert_eq!(&wire[..32], &key.private[..]);
        assert_eq!(&wire[32..], key.public());
        assert_eq!(X25519.pubkey_from_secret(&wire[..32].try_into().unwrap()), *key.public());
        assert_ne!(*key.public(), [0u8; 32]);
    }

    #[test]
    fn preview_and_claim_expose_the_scanned_ticket() {
        let token = [0xA5; 32];
        let uri = ticket_uri(&token);
        let preview = preview_json(&uri).expect("preview");
        assert!(preview.contains("\"kind\":\"online-ticket\""));
        assert!(preview.contains("\"domain\":\"lab.r9\""));
        assert!(preview.contains("https://enroll.lab.r9/v1/claim"));

        let public = x25519(0x42);
        let (endpoint, claim) = build_claim(&uri, &public).expect("claim");
        assert_eq!(endpoint, "https://enroll.lab.r9/v1/claim");
        assert_eq!(&claim[16..48], &public);
        assert_eq!(&claim[48..80], &crypto::mac::blake3_keyed(&token, &public));
    }

    #[test]
    fn r9eb1_bundle_verifies_against_the_qr_anchor() {
        let user = mint(7, 1001, ENROLLED_ROLES, 0x05, x25519(0x41));
        let edge = mint(8, 0, CertFlags::NODE, 0, x25519(0x42));
        let bundle = EnrollBundle {
            has_subca: false,
            ca_kid: 1,
            current_epoch: 2,
            pop_ttl_secs: 120,
            ca_ed25519_pub: root_pub(),
            user_cert: user,
            subca_cert: MeshCert::empty(),
            subca_ed25519_pub: [0u8; 32],
            edge_cert: edge,
            wrapped_psk: None,
        };
        let uri = ticket_uri(&[0xA5; 32]);
        let json = verify_bundle_json(&uri, &bundle.to_bytes(), 2).expect("verify");
        assert!(json.contains("\"uid\":1001"));
        assert!(json.contains(&hex(&user.to_bytes())));

        let mut tampered = bundle.to_bytes();
        tampered[44 + 130] ^= 1;
        assert!(verify_bundle_json(&uri, &tampered, 2).is_err());
    }

    #[test]
    fn malformed_uris_and_wrong_kinds_are_refused() {
        assert_eq!(
            preview_json("https://example.com"),
            Err(EnrollError::Qr(QrError::BadUriScheme))
        );
        assert_eq!(
            build_claim("r9enroll://v1/AAAA", &[0u8; 32]),
            Err(EnrollError::Qr(QrError::BadMagic))
        );
    }
}
