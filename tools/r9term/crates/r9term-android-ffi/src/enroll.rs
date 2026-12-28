//! Canonical enrollment: local X25519 key generation, `R9QR\0` URI
//! decode/preview, 80-byte claim bodies, and `R9ENROL\0` verification.
//! Everything here is pure host-testable Rust.

use std::sync::Mutex;

use crypto::identity::{CertificateRef, Domain, Principal, Revocations, Uid};
use crypto::mac::blake3_hash;
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use r9term_proto::enrollment::{
    EnrollmentQr, Error as EnrollmentError, ParsedBundle, QrKind, build_claim_request,
};
use zeroize::Zeroizing;

static PENDING_PUBLIC: Mutex<Option<[u8; 32]>> = Mutex::new(None);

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
    /// The QR, bundle or certificate chain was refused.
    Qr(EnrollmentError),
    /// The platform RNG failed.
    Random,
    /// An online claim needs a nonzero 32-byte public key.
    BadPublicKey,
    /// The caller has not generated the local pending key for this enrollment.
    MissingPendingKey,
}

impl From<EnrollmentError> for EnrollError {
    fn from(error: EnrollmentError) -> Self {
        Self::Qr(error)
    }
}

fn pending_public() -> Option<[u8; 32]> {
    PENDING_PUBLIC.lock().unwrap_or_else(|e| e.into_inner()).as_ref().copied()
}

/// Generate a fresh domain-unique X25519 identity and remember its public half
/// for the matching verification call.
pub fn generate_domain_keypair() -> Result<DomainKeypair, EnrollError> {
    let private = Zeroizing::new(random_32()?);
    let public = X25519.pubkey_from_secret(&private);
    *PENDING_PUBLIC.lock().unwrap_or_else(|e| e.into_inner()) = Some(public);
    Ok(DomainKeypair { private, public })
}

fn random_32() -> Result<[u8; 32], EnrollError> {
    let mut out = [0u8; 32];
    getrandom::fill(&mut out).map_err(|_| EnrollError::Random)?;
    Ok(out)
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

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { ALPHABET[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[(n & 0x3f) as usize] as char } else { '=' });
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
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_root_fields(out: &mut String, qr: &EnrollmentQr) {
    let anchor = qr.anchor();
    out.push_str(",\"root_kid\":");
    out.push_str(&anchor.key.kid.get().to_string());
    out.push_str(",\"root_issuer\":\"");
    out.push_str(&anchor.key.issuer_id.to_string());
    out.push_str("\",\"root_ed25519_pub\":\"");
    out.push_str(&hex(&anchor.key.ed25519_pub));
    out.push('"');
}

/// A JSON enrollment preview for the Compose confirmation card. No token or
/// private material is included.
pub fn preview_json(uri: &str) -> Result<String, EnrollError> {
    let qr = EnrollmentQr::from_uri(uri)?;
    let mut out = String::with_capacity(512);
    out.push_str("{\"kind\":\"");
    out.push_str(match &qr.kind() {
        QrKind::OnlineTicket { .. } => "online-ticket",
        QrKind::OfflineFile { .. } => "offline-file",
    });
    out.push_str("\",\"domain\":");
    push_json_string(&mut out, qr.domain());
    push_root_fields(&mut out, &qr);
    out.push_str(",\"gateway\":");
    push_json_string(&mut out, qr.gateway());
    out.push_str(",\"sas\":");
    out.push_str(&qr.sas_digits().to_string());
    if let QrKind::OnlineTicket { enroll_endpoint, .. } = qr.kind() {
        out.push_str(",\"enroll_endpoint\":");
        push_json_string(&mut out, enroll_endpoint);
    }
    if let QrKind::OfflineFile { file_bytes, digest } = qr.kind() {
        out.push_str(",\"file_bytes\":");
        out.push_str(&file_bytes.to_string());
        out.push_str(",\"digest\":\"");
        out.push_str(&hex(digest));
        out.push('"');
    }
    out.push('}');
    Ok(out)
}

/// Build the 80-byte claim request for a canonical online ticket.
///
/// The returned endpoint is the QR's enrollment endpoint.
pub fn build_claim(
    uri: &str,
    phone_static_x25519_pub: &[u8; 32],
) -> Result<(String, [u8; 80]), EnrollError> {
    if *phone_static_x25519_pub == [0; 32] {
        return Err(EnrollError::BadPublicKey);
    }
    let qr = EnrollmentQr::from_uri(uri)?;
    let QrKind::OnlineTicket { one_time_token, enroll_endpoint, .. } = qr.kind() else {
        return Err(EnrollError::Qr(EnrollmentError::WrongKind));
    };
    Ok((enroll_endpoint.clone(), build_claim_request(one_time_token, phone_static_x25519_pub)))
}

/// A domain-scoped view used only where the caller has no CRL distribution
/// channel (Android's enrollment RPC surface). It still checks the signed
/// credential chains, roles, bindings, validity and ceilings.
struct Unrevoked {
    domain: Domain,
}

impl Revocations for Unrevoked {
    fn domain(&self) -> Domain {
        self.domain
    }

    fn min_valid_epoch(&self) -> u16 {
        0
    }

    fn is_certificate_revoked(&self, _reference: CertificateRef) -> bool {
        false
    }

    fn is_user_revoked(&self, _domain: Domain, _uid: Uid) -> bool {
        false
    }
}

struct VerifiedParts<'a> {
    qr: EnrollmentQr,
    bundle: ParsedBundle<'a>,
    user_uid: u64,
    user_serial: u64,
    epoch: u16,
}

fn verify_canonical<'a>(
    uri: &str,
    bundle_bytes: &'a [u8],
    current_epoch: u16,
    pending_public: &[u8; 32],
) -> Result<VerifiedParts<'a>, EnrollError> {
    let qr = EnrollmentQr::from_uri(uri)?;
    let bundle = ParsedBundle::from_bytes(bundle_bytes)?;
    if current_epoch == 0 {
        return Err(EnrollmentError::InvalidField.into());
    }
    if qr.anchor() != bundle.root() {
        return Err(EnrollmentError::AnchorMismatch.into());
    }
    if bundle.epoch() > current_epoch {
        return Err(EnrollmentError::FutureEpoch.into());
    }
    let gateway_key = match qr.kind() {
        QrKind::OnlineTicket { gateway_x25519_pub, .. } => *gateway_x25519_pub,
        QrKind::OfflineFile { .. } => {
            qr.check_file_commitment(bundle_bytes)?;
            bundle.gateway_credential().leaf().fields.static_x25519_pub
        }
    };
    let view = Unrevoked { domain: qr.anchor().domain };
    let user = bundle
        .user_credential()
        .verify(qr.anchor(), pending_public, current_epoch, &view)
        .map_err(EnrollmentError::Credential)?;
    let Principal::User(_, uid) = user.principal() else {
        return Err(EnrollmentError::WrongRole.into());
    };
    let user_uid = uid.get();
    let user_serial = user.leaf().fields.reference.serial.get();
    bundle
        .gateway_credential()
        .verify(qr.anchor(), &gateway_key, current_epoch, &view)
        .map_err(EnrollmentError::Credential)?;
    Ok(VerifiedParts { qr, bundle, user_uid, user_serial, epoch: current_epoch })
}

fn verified_json(parts: &VerifiedParts<'_>) -> String {
    let (user_cred, gateway_cred) = parts.bundle.credential_bytes();
    let mut out =
        String::with_capacity(1024 + base64(user_cred).len() + base64(gateway_cred).len());
    out.push_str("{\"domain\":");
    push_json_string(&mut out, parts.qr.domain());
    out.push_str(",\"endpoint\":");
    push_json_string(&mut out, parts.qr.gateway());
    push_root_fields(&mut out, &parts.qr);
    out.push_str(",\"observed_epoch\":");
    out.push_str(&parts.bundle.epoch().to_string());
    out.push_str(",\"epoch\":");
    out.push_str(&parts.epoch.to_string());
    out.push_str(",\"sas\":");
    out.push_str(&parts.qr.sas_digits().to_string());
    out.push_str(",\"uid\":\"");
    out.push_str(&parts.user_uid.to_string());
    out.push_str("\",\"serial\":\"");
    out.push_str(&parts.user_serial.to_string());
    out.push_str("\",\"user_cred_digest\":\"");
    out.push_str(&hex(&blake3_hash(user_cred)));
    out.push_str("\",\"gateway_cred_digest\":\"");
    out.push_str(&hex(&blake3_hash(gateway_cred)));
    out.push_str("\",\"user_cred\":\"");
    out.push_str(&base64(user_cred));
    out.push_str("\",\"gateway_cred\":\"");
    out.push_str(&base64(gateway_cred));
    out.push_str("\"}");
    out
}

/// Verify a canonical online or offline bundle using the pending key generated
/// by [`generate_domain_keypair`].
pub fn verify_bundle_json(
    uri: &str,
    bundle_bytes: &[u8],
    current_epoch: u16,
) -> Result<String, EnrollError> {
    let pending = pending_public().ok_or(EnrollError::MissingPendingKey)?;
    verify_bundle_json_with_key(uri, bundle_bytes, current_epoch, &pending)
}

/// Verify a canonical online or offline bundle against an explicit local key.
pub fn verify_bundle_json_with_key(
    uri: &str,
    bundle_bytes: &[u8],
    current_epoch: u16,
    pending_public: &[u8; 32],
) -> Result<String, EnrollError> {
    let parts = verify_canonical(uri, bundle_bytes, current_epoch, pending_public)?;
    Ok(verified_json(&parts))
}

/// Verify a canonical offline file bundle using the pending local key.
pub fn verify_offline_json(
    uri: &str,
    bundle_bytes: &[u8],
    current_epoch: u16,
) -> Result<String, EnrollError> {
    let qr = EnrollmentQr::from_uri(uri)?;
    if !matches!(qr.kind(), QrKind::OfflineFile { .. }) {
        return Err(EnrollmentError::WrongKind.into());
    }
    verify_bundle_json(uri, bundle_bytes, current_epoch)
}

/// The node id a public key derives, exposed for JNI previews.
pub fn node_id(pubkey: &[u8; 32]) -> [u8; 16] {
    node_id_from_pubkey(pubkey)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::key::{DalekEd25519, Ed25519Signer};
    use crypto::identity::*;
    use ds::idset64::IdSet64;
    use r9term_proto::enrollment::{URI_PREFIX, encode_bundle};

    const ROOT_SEED: [u8; 32] = [0x11; 32];
    const DOMAIN: &str = "lab.r9";
    const GATEWAY: &str = "tcp!edge.test!17010";
    const ENDPOINT: &str = "tcp!enroll.test!17011";

    fn root() -> RootPin {
        RootPin {
            domain: Domain::from_name(DOMAIN),
            key: AuthorityKey {
                issuer_id: IssuerId::new([0x11; 16]).unwrap(),
                kid: KeyId::new(7).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
            },
        }
    }

    fn x25519(seed: u8) -> [u8; 32] {
        X25519.pubkey_from_secret(&[seed; 32])
    }

    fn credential(subject: Subject, serial: u64, public: [u8; 32]) -> ParsedCredential {
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: root().domain,
                issuer_id: root().key.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: root().key.kid,
            valid_from: 1,
            expires: 100,
            static_x25519_pub: public,
            beacon_signing_pub: match subject {
                Subject::Authority(_) => [0; 32],
                _ => DalekEd25519.pubkey_from_seed(&[0x66; 32]),
            },
            subject,
        };
        let leaf = BundledCertificate::sign(fields, &IdSet64::new(), &ROOT_SEED).unwrap();
        ParsedCredential::new(leaf, None).unwrap()
    }

    fn canonical_credentials(user_public: [u8; 32]) -> (ParsedCredential, ParsedCredential) {
        (
            credential(Subject::User(Uid::new(1001).unwrap()), 7, user_public),
            credential(Subject::Node, 8, x25519(0x42)),
        )
    }

    fn ticket_uri(token: &[u8; 32]) -> String {
        EnrollmentQr::online(root(), DOMAIN, GATEWAY, x25519(0x42), *token, ENDPOINT)
            .unwrap()
            .to_uri()
            .as_str()
            .to_owned()
    }

    fn bundle_uri_and_bytes(
        user_public: [u8; 32],
    ) -> (String, Vec<u8>, ParsedCredential, ParsedCredential) {
        let (user, gateway) = canonical_credentials(user_public);
        let bytes = encode_bundle(&root(), 5, 120, &user, &gateway, None).unwrap();
        let parsed = ParsedBundle::from_bytes(&bytes).unwrap();
        let qr = EnrollmentQr::offline(root(), DOMAIN, GATEWAY, &parsed).unwrap();
        (qr.to_uri().as_str().to_owned(), bytes, user, gateway)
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
    fn preview_and_claim_expose_the_scanned_ticket_without_the_token() {
        let token = [0xA5; 32];
        let uri = ticket_uri(&token);
        let preview = preview_json(&uri).expect("preview");
        assert!(preview.contains("\"kind\":\"online-ticket\""));
        assert!(preview.contains("\"domain\":\"lab.r9\""));
        assert!(preview.contains("\"root_kid\":7"));
        assert!(preview.contains("\"gateway\":\"tcp!edge.test!17010\""));
        assert!(preview.contains("\"enroll_endpoint\":\"tcp!enroll.test!17011\""));
        assert!(!preview.contains("a5a5"));
        assert!(!preview.contains("token"));

        let public = x25519(0x42);
        let (endpoint, claim) = build_claim(&uri, &public).expect("claim");
        assert_eq!(endpoint, ENDPOINT);
        assert_eq!(&claim[16..48], &public);
        assert_eq!(&claim[48..80], &crypto::mac::blake3_keyed(&token, &public));
        let mut id = crypto::mac::Blake3::new();
        id.update(b"r9 invite id");
        id.update(&token);
        assert_eq!(&claim[..16], &id.finalize()[..16]);
    }

    #[test]
    fn canonical_bundle_verifies_for_online_and_offline_flows() {
        let key = generate_domain_keypair().expect("rng");
        let public = *key.public();
        let (offline_uri, bytes, _user, _gateway) = bundle_uri_and_bytes(public);
        let offline = verify_bundle_json_with_key(&offline_uri, &bytes, 5, &public).unwrap();
        assert!(offline.contains("\"domain\":\"lab.r9\""));
        assert!(offline.contains("\"endpoint\":\"tcp!edge.test!17010\""));
        assert!(offline.contains("\"root_issuer\":\"11111111111111111111111111111111\""));
        assert!(offline.contains("\"observed_epoch\":5"));
        assert!(offline.contains("\"epoch\":5"));
        assert!(offline.contains("\"uid\":\"1001\""));
        assert!(offline.contains("\"serial\":\"7\""));
        assert!(offline.contains("\"user_cred_digest\":\""));
        assert!(offline.contains("\"user_cred\":\""));
        let token = [0xaf; 32];
        let online_uri = ticket_uri(&token);
        let online = verify_bundle_json_with_key(&online_uri, &bytes, 5, &public).unwrap();
        assert!(online.contains("\"domain\":\"lab.r9\""));
        assert!(online.contains("\"user_cred_digest\":\""));
        assert!(online.contains("\"root_issuer\":\"11111111111111111111111111111111\""));

        let token_preview = preview_json(&offline_uri).unwrap();
        assert!(token_preview.contains("\"kind\":\"offline-file\""));
        assert!(token_preview.contains("\"file_bytes\":"));
        assert!(!token_preview.contains("\"enroll_endpoint\""));

        let mut tampered = bytes.clone();
        tampered[96 + 16 + 192] ^= 1;
        assert!(verify_bundle_json_with_key(&offline_uri, &tampered, 5, &public).is_err());
        assert!(
            verify_bundle_json_with_key(&online_uri, &bytes[..bytes.len() - 1], 5, &public)
                .is_err()
        );
        assert!(verify_bundle_json_with_key(&online_uri, &bytes, 4, &public).is_err());
        let other = generate_domain_keypair().expect("rng");
        assert!(verify_bundle_json_with_key(&offline_uri, &bytes, 5, other.public()).is_err());
    }

    #[test]
    fn rejects_legacy_formats_and_wrong_kinds() {
        let key = generate_domain_keypair().expect("rng");
        let (offline_uri, mut bytes, _user, _gateway) = bundle_uri_and_bytes(*key.public());
        for uri in ["https://example.com", "r9enroll://v1/AAAA", "r9enroll://v2/AAAA"] {
            assert!(preview_json(uri).is_err(), "{uri}");
        }
        assert!(build_claim("r9enroll://v1/AAAA", &x25519(0x42)).is_err());
        bytes[..8].copy_from_slice(b"R9ENROL2");
        assert_eq!(ParsedBundle::from_bytes(&bytes).err(), Some(EnrollmentError::Unsupported));
        let mut old = bytes.clone();
        old[..8].copy_from_slice(b"R9EB1\0\0\0");
        assert_eq!(ParsedBundle::from_bytes(&old).err(), Some(EnrollmentError::Unsupported));
        let qr = EnrollmentQr::from_uri(&offline_uri).unwrap();
        let mut raw = qr.to_bytes().to_vec();
        raw[..5].copy_from_slice(b"R9QR2");
        assert_eq!(EnrollmentQr::from_bytes(&raw).err(), Some(EnrollmentError::Unsupported));
        assert!(offline_uri.starts_with(URI_PREFIX));
        assert_eq!(
            build_claim(&offline_uri, &x25519(0x42)).err(),
            Some(EnrollError::Qr(EnrollmentError::WrongKind))
        );
    }
}
