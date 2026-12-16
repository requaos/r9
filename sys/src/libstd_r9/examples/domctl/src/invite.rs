//! `R9QR1` enrollment invitation builder and base64url framing.
//!
//! Mode A stages a one-time ticket under `invites_dir`; Mode B carries two
//! pre-signed certificates.  Both produce the same
//! `r9enroll://v1/<base64url_nopad(R9QR1)>` URI that `r9term` scans.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;

use crypto::cert::{CertFlags, MESH_CERT_LEN, MeshCert};
use crypto::mac::{Blake3, blake3_keyed};

/// The URI scheme prefix before the base64url payload.
pub const R9_QR_URI_PREFIX: &str = "r9enroll://v1/";
/// The five-byte binary envelope magic.
pub const R9_QR_MAGIC: [u8; 5] = *b"R9QR1";
/// A one-time online ticket.
pub const QR_KIND_TICKET: u8 = 0x01;
/// A pre-signed air-gapped bundle.
pub const QR_KIND_OFFLINE_BUNDLE: u8 = 0x02;

/// What `main` prints beside the rendered matrix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InviteSummary {
    /// The scannable URI.
    pub qr_uri: String,
    /// The target auth domain.
    pub domain: String,
    /// The human label for the invitee.
    pub label_user: String,
    /// The six-digit BLAKE3 short authentication string, 0..1_000_000.
    pub sas_digits: u32,
    /// The ticket TTL, or `None` for an offline bundle.
    pub ttl_secs: Option<u32>,
    /// The groups the invite grants.
    pub groups_mask: u64,
    /// The staged ticket path, or `None` for an offline bundle.
    pub ticket_path: Option<String>,
}

/// Mode A inputs.
pub struct TicketParams<'a> {
    /// The target auth domain.
    pub domain: &'a str,
    /// The human label for the invitee.
    pub user: &'a str,
    /// The invitee's principal UID.
    pub principal_uid: u32,
    /// `user` (a `NODE | USER` certificate) or `node` (`NODE` alone).
    pub role: &'a str,
    /// The groups the invite grants.
    pub groups_mask: u64,
    /// The most the issuing officer may grant.
    pub issuer_allowed_groups: u64,
    /// Ticket lifetime in seconds.
    pub ttl_secs: u32,
    /// The current Unix time.
    pub now_unix: u64,
    /// The root authority key id.
    pub ca_kid: u16,
    /// The root authority Ed25519 public key.
    pub ca_ed25519_pub: [u8; 32],
    /// The entry gateway's NODE certificate.
    pub edge_cert: MeshCert,
    /// The gateway's dial string.
    pub edge_dial: &'a str,
    /// The HTTPS claim endpoint.
    pub enroll_endpoint: &'a str,
    /// Where the ticket record is staged.
    pub invites_dir: &'a str,
}

/// Mode B inputs.
pub struct OfflineBundleParams<'a> {
    /// The target auth domain.
    pub domain: &'a str,
    /// The human label for the invitee.
    pub label_user: &'a str,
    /// The root authority key id.
    pub ca_kid: u16,
    /// The root authority Ed25519 public key.
    pub ca_ed25519_pub: [u8; 32],
    /// The invitee's pre-signed certificate.
    pub user_cert: MeshCert,
    /// The entry gateway's NODE certificate.
    pub edge_cert: MeshCert,
    /// The gateway's dial string.
    pub edge_dial: &'a str,
    /// The domain PSK, appended so `auth/enroll` can seal it in the vault.
    pub domain_psk: Option<[u8; 32]>,
}

/// Stage the one-time ticket and build the Mode A URI.
pub fn build_online_ticket_invite(
    params: &TicketParams<'_>,
    csprng_token: &[u8; 32],
) -> Result<InviteSummary, &'static str> {
    validate_lp_str(params.domain, "domain")?;
    validate_lp_str(params.user, "user")?;
    validate_lp_str(params.edge_dial, "edge_dial")?;
    validate_lp_str(params.enroll_endpoint, "enroll_endpoint")?;

    if (params.groups_mask & !params.issuer_allowed_groups) != 0 {
        return Err("requested groups_mask exceeds issuer authority groups_mask");
    }
    if (params.edge_cert.cert_flags & CertFlags::NODE) == 0
        || (params.edge_cert.cert_flags & CertFlags::AUTHORITY) != 0
    {
        return Err("edge_cert must assert CertFlags::NODE without AUTHORITY");
    }
    let user_role = match params.role {
        "user" => true,
        "node" => false,
        _ => return Err("role must be user or node"),
    };
    if (user_role && params.principal_uid == 0) || params.principal_uid == r9_rbac::ANON_UID {
        return Err("an invitation cannot grant UID 0 or ANON_UID");
    }
    if params.ttl_secs == 0 {
        return Err("ticket ttl_secs must be non-zero");
    }

    let mut id_hasher = Blake3::new();
    id_hasher.update(b"r9 invite id");
    id_hasher.update(csprng_token);
    let token_digest = id_hasher.finalize();
    let ticket_id_hex = hex_encode(&token_digest[..16]);

    fs::create_dir_all(params.invites_dir).map_err(|_| "failed creating invites directory")?;
    let stage_path = format!("{}/{}.ticket", params.invites_dir, ticket_id_hex);
    let expires_unix = params.now_unix.saturating_add(u64::from(params.ttl_secs));

    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage_path)
            .map_err(|_| "failed creating atomic ticket file")?;
        let mut token_hex = hex_encode(csprng_token);
        let mut record = format!(
            "domain={}\nuser={}\nuid={}\nrole={}\ngroups=0x{:016x}\nexpires_unix={}\ntoken_blake3_key={}\nstate=PENDING_POP\n",
            params.domain,
            params.user,
            params.principal_uid,
            params.role,
            params.groups_mask,
            expires_unix,
            token_hex,
        );
        zeroize_string(&mut token_hex);
        let write_res = f.write_all(record.as_bytes());
        zeroize_string(&mut record);
        write_res.map_err(|_| "failed writing ticket record")?;
    }

    let mut raw = Vec::with_capacity(256);
    raw.extend_from_slice(&R9_QR_MAGIC);
    raw.push(QR_KIND_TICKET);
    raw.extend_from_slice(&params.ca_kid.to_le_bytes());
    raw.extend_from_slice(&params.ca_ed25519_pub);
    push_lp_str(&mut raw, params.domain);
    raw.extend_from_slice(&params.edge_cert.node_id);
    raw.extend_from_slice(&params.edge_cert.static_x25519_pub);
    raw.extend_from_slice(csprng_token);
    push_lp_str(&mut raw, params.edge_dial);
    push_lp_str(&mut raw, params.enroll_endpoint);

    let sas_digits = compute_six_digit_sas(&raw);
    let qr_uri = format!("{}{}", R9_QR_URI_PREFIX, encode_base64url_nopad(&raw));
    raw.fill(0);
    std::hint::black_box(raw.as_slice());

    Ok(InviteSummary {
        qr_uri,
        domain: params.domain.to_string(),
        label_user: params.user.to_string(),
        sas_digits,
        ttl_secs: Some(params.ttl_secs),
        groups_mask: params.groups_mask,
        ticket_path: Some(stage_path),
    })
}

/// Build the Mode B URI around two already-signed certificates.
pub fn build_offline_bundle_invite(
    params: &OfflineBundleParams<'_>,
) -> Result<InviteSummary, &'static str> {
    validate_lp_str(params.domain, "domain")?;
    validate_lp_str(params.label_user, "label_user")?;
    validate_lp_str(params.edge_dial, "edge_dial")?;

    let required_user_flags = CertFlags::NODE | CertFlags::USER;
    if params.user_cert.cert_flags != required_user_flags {
        return Err("offline user_cert must assert exact CertFlags::NODE | CertFlags::USER (0x03)");
    }
    if params.user_cert.principal_uid() == 0
        || params.user_cert.principal_uid() == r9_rbac::ANON_UID
        || params.user_cert.serial_id() == 0
    {
        return Err("offline user_cert carries reserved UID or zero serial");
    }
    if (params.edge_cert.cert_flags & CertFlags::NODE) == 0
        || (params.edge_cert.cert_flags & CertFlags::AUTHORITY) != 0
    {
        return Err("offline edge_cert must assert CertFlags::NODE without AUTHORITY");
    }

    let mut raw = Vec::with_capacity(41 + params.domain.len() + MESH_CERT_LEN * 2 + 64);
    raw.extend_from_slice(&R9_QR_MAGIC);
    raw.push(QR_KIND_OFFLINE_BUNDLE);
    raw.extend_from_slice(&params.ca_kid.to_le_bytes());
    raw.extend_from_slice(&params.ca_ed25519_pub);
    push_lp_str(&mut raw, params.domain);
    raw.extend_from_slice(&params.user_cert.to_bytes());
    raw.extend_from_slice(&params.edge_cert.to_bytes());
    push_lp_str(&mut raw, params.edge_dial);
    if let Some(psk) = &params.domain_psk {
        raw.extend_from_slice(psk);
    }

    let sas_digits = compute_six_digit_sas(&raw);
    let qr_uri = format!("{}{}", R9_QR_URI_PREFIX, encode_base64url_nopad(&raw));

    Ok(InviteSummary {
        qr_uri,
        domain: params.domain.to_string(),
        label_user: params.label_user.to_string(),
        sas_digits,
        ttl_secs: None,
        groups_mask: params.user_cert.groups_mask(),
        ticket_path: None,
    })
}

/// `Keyed_BLAKE3(("r9 qr sas" padded to 32 bytes), payload)` mod 1_000_000.
pub fn compute_six_digit_sas(payload: &[u8]) -> u32 {
    let mut sas_key = [0u8; 32];
    sas_key[..9].copy_from_slice(b"r9 qr sas");
    let digest = blake3_keyed(&sas_key, payload);
    let word = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    word % 1_000_000
}

fn validate_lp_str(s: &str, field: &'static str) -> Result<(), &'static str> {
    if s.is_empty() || s.len() > 255 {
        return Err(field);
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(field);
    }
    if field == "domain" && s.bytes().any(|b| b.is_ascii_whitespace() || b == b'/') {
        return Err(field);
    }
    Ok(())
}

fn zeroize_string(s: &mut String) {
    let zeros = "\0".repeat(s.len());
    s.replace_range(.., &zeros);
    std::hint::black_box(s.as_bytes());
    s.clear();
}

fn push_lp_str(out: &mut Vec<u8>, s: &str) {
    out.push(s.len() as u8);
    out.extend_from_slice(s.as_bytes());
}

/// Unpadded URL-safe base64.
pub fn encode_base64url_nopad(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = (u32::from(data[i]) << 16) | (u32::from(data[i + 1]) << 8) | u32::from(data[i + 2]);
        out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        out.push(ALPHABET[(n & 0x3F) as usize] as char);
        i += 3;
    }
    match data.len() - i {
        1 => {
            let n = u32::from(data[i]) << 16;
            out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        }
        2 => {
            let n = (u32::from(data[i]) << 16) | (u32::from(data[i + 1]) << 8);
            out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        }
        _ => {}
    }
    out
}

/// Lowercase hex.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{DalekEd25519, MESH_CERT_VERSION, hash_auth_domain};
    use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

    const TOKEN: [u8; 32] = [0xA5; 32];

    fn cert(seed: u8, flags: u8, serial: u32, uid: u32, groups: u64) -> MeshCert {
        let public = X25519.pubkey_from_secret(&[seed; 32]);
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = groups.to_le_bytes();
        cert.domain_hash = hash_auth_domain("lab.r9");
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
        cert
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("r9-domctl-invite-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn decode_base64url(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut acc = 0u32;
        let mut bits = 0u32;
        for c in s.bytes() {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'-' => 62,
                b'_' => 63,
                _ => panic!("bad base64url char"),
            };
            acc = (acc << 6) | u32::from(v);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        out
    }

    fn summary_payload(summary: &InviteSummary) -> Vec<u8> {
        let encoded = summary.qr_uri.strip_prefix(R9_QR_URI_PREFIX).unwrap();
        decode_base64url(encoded)
    }

    #[test]
    fn ticket_invite_stages_record_and_encodes_wire_layout() {
        let dir = scratch("ticket");
        let edge = cert(0x31, CertFlags::NODE, 7, 0, 0);
        let params = TicketParams {
            domain: "lab.r9",
            user: "larry-phone",
            principal_uid: 1001,
            role: "user",
            groups_mask: 0x05,
            issuer_allowed_groups: 0x2F,
            ttl_secs: 300,
            now_unix: 1_000,
            ca_kid: 1,
            ca_ed25519_pub: [0x11; 32],
            edge_cert: edge,
            edge_dial: "tcp!10.0.0.1!564",
            enroll_endpoint: "https://enroll.lab.r9/v1/claim",
            invites_dir: dir.to_str().unwrap(),
        };
        let summary = build_online_ticket_invite(&params, &TOKEN).expect("invite");
        assert_eq!(summary.ttl_secs, Some(300));
        assert_eq!(summary.groups_mask, 0x05);
        assert_eq!(summary.sas_digits, compute_six_digit_sas(&summary_payload(&summary)));

        let ticket_path = summary.ticket_path.as_ref().expect("ticket path");
        let text = fs::read_to_string(ticket_path).expect("ticket record");
        assert!(text.contains("domain=lab.r9"));
        assert!(text.contains("user=larry-phone"));
        assert!(text.contains("uid=1001"));
        assert!(text.contains("groups=0x0000000000000005"));
        assert!(text.contains("expires_unix=1300"));
        assert!(text.contains(&hex_encode(&TOKEN)));
        assert!(text.contains("state=PENDING_POP"));

        let payload = summary_payload(&summary);
        assert_eq!(&payload[..5], &R9_QR_MAGIC);
        assert_eq!(payload[5], QR_KIND_TICKET);
        assert_eq!(u16::from_le_bytes([payload[6], payload[7]]), 1);
        assert_eq!(&payload[8..40], &[0x11; 32]);
        assert_eq!(payload[40], 6);
        assert_eq!(&payload[41..47], b"lab.r9");
        assert_eq!(&payload[47..63], &edge.node_id);
        assert_eq!(&payload[63..95], &edge.static_x25519_pub);
        assert_eq!(&payload[95..127], &TOKEN);
        assert_eq!(payload[127], 16);
        assert_eq!(&payload[128..144], b"tcp!10.0.0.1!564");
    }

    #[test]
    fn ticket_invite_refuses_group_escalation() {
        let dir = scratch("escalation");
        let params = TicketParams {
            domain: "lab.r9",
            user: "eve",
            principal_uid: 1002,
            role: "user",
            groups_mask: 0x80,
            issuer_allowed_groups: 0x2F,
            ttl_secs: 300,
            now_unix: 1_000,
            ca_kid: 1,
            ca_ed25519_pub: [0x11; 32],
            edge_cert: cert(0x31, CertFlags::NODE, 7, 0, 0),
            edge_dial: "tcp!10.0.0.1!564",
            enroll_endpoint: "https://enroll.lab.r9/v1/claim",
            invites_dir: dir.to_str().unwrap(),
        };
        assert_eq!(
            build_online_ticket_invite(&params, &TOKEN),
            Err("requested groups_mask exceeds issuer authority groups_mask")
        );
    }

    #[test]
    fn offline_bundle_encodes_both_certificates() {
        let user = cert(0x41, CertFlags::NODE | CertFlags::USER, 614, 1002, 0x05);
        let edge = cert(0x42, CertFlags::NODE, 615, 0, 0);
        let params = OfflineBundleParams {
            domain: "lab.r9",
            label_user: "curly-phone",
            ca_kid: 1,
            ca_ed25519_pub: [0x11; 32],
            user_cert: user,
            edge_cert: edge,
            edge_dial: "tcp!10.9.0.1!564",
            domain_psk: None,
        };
        let summary = build_offline_bundle_invite(&params).expect("offline invite");
        assert_eq!(summary.ttl_secs, None);
        assert_eq!(summary.groups_mask, 0x05);
        let payload = summary_payload(&summary);
        assert_eq!(&payload[..5], &R9_QR_MAGIC);
        assert_eq!(payload[5], QR_KIND_OFFLINE_BUNDLE);
        let certs = 5 + 1 + 2 + 32 + 1 + "lab.r9".len();
        assert_eq!(&payload[certs..certs + MESH_CERT_LEN], &user.to_bytes());
        assert_eq!(&payload[certs + MESH_CERT_LEN..certs + MESH_CERT_LEN * 2], &edge.to_bytes());
        assert_eq!(payload[certs + MESH_CERT_LEN * 2], 16);
        assert_eq!(&payload[certs + MESH_CERT_LEN * 2 + 1..], b"tcp!10.9.0.1!564");
    }

    #[test]
    fn base64url_is_unpadded_and_round_trips() {
        for len in 0..40usize {
            let data: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_mul(37)).collect();
            let encoded = encode_base64url_nopad(&data);
            assert!(!encoded.contains('='));
            assert_eq!(decode_base64url(&encoded), data);
        }
    }

    #[test]
    fn sas_is_stable_and_six_digits() {
        let a = compute_six_digit_sas(b"payload");
        assert_eq_sas(a);
        assert_eq!(a, compute_six_digit_sas(b"payload"));
        assert_ne!(a, compute_six_digit_sas(b"payload2"));
    }

    fn assert_eq_sas(v: u32) {
        assert!(v < 1_000_000);
    }

    #[test]
    fn invite_rejects_newline_injection_anon_uid_zero_ttl_and_authority_certs() {
        let dir = scratch("hardening");
        let edge = cert(0x31, CertFlags::NODE, 7, 0, 0);
        let base = TicketParams {
            domain: "lab.r9",
            user: "eve\ngroups=0xffffffffffffffff\nuid=1",
            principal_uid: 1002,
            role: "user",
            groups_mask: 0x01,
            issuer_allowed_groups: 0x2F,
            ttl_secs: 300,
            now_unix: 1_000,
            ca_kid: 1,
            ca_ed25519_pub: [0x11; 32],
            edge_cert: edge,
            edge_dial: "tcp!10.0.0.1!564",
            enroll_endpoint: "https://enroll.lab.r9/v1/claim",
            invites_dir: dir.to_str().unwrap(),
        };
        assert!(build_online_ticket_invite(&base, &TOKEN).is_err(), "newline injection refused");

        let anon = TicketParams { user: "eve", principal_uid: u32::MAX, ..base };
        assert!(build_online_ticket_invite(&anon, &TOKEN).is_err(), "ANON_UID refused");

        let zero_ttl = TicketParams { user: "eve", ttl_secs: 0, ..base };
        assert!(build_online_ticket_invite(&zero_ttl, &TOKEN).is_err(), "zero TTL refused");

        let bad_role = TicketParams { user: "eve", role: "admin", ..base };
        assert!(build_online_ticket_invite(&bad_role, &TOKEN).is_err(), "unknown role refused");
        let node = TicketParams { user: "cpu01", role: "node", principal_uid: 0, ..base };
        let summary = build_online_ticket_invite(&node, &TOKEN).expect("a node invite has uid 0");
        let text = fs::read_to_string(summary.ticket_path.unwrap()).unwrap();
        assert!(text.contains("uid=0\nrole=node\n"), "{text}");

        let auth_user =
            cert(0x41, CertFlags::NODE | CertFlags::USER | CertFlags::AUTHORITY, 614, 1002, 0x05);
        let offline = OfflineBundleParams {
            domain: "lab.r9",
            label_user: "eve",
            ca_kid: 1,
            ca_ed25519_pub: [0x11; 32],
            user_cert: auth_user,
            edge_cert: edge,
            edge_dial: "tcp!10.9.0.1!564",
            domain_psk: None,
        };
        assert!(build_offline_bundle_invite(&offline).is_err(), "AUTHORITY user_cert refused");
    }
}
