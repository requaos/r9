//! Atomic one-time canonical ticket redemption.
//!
//! A ticket is staged as `<invites>/<ticket_id>.ticket`; redemption renames
//! it to `.claiming` before reading, so exactly one concurrent claimer can
//! win. The file is scrubbed and removed whatever the outcome.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use crypto::identity::Domain;
use crypto::mac::{Blake3, blake3_keyed};
use ds::idset64::IdSet64;
use r9term_proto::enrollment::psk_wrap_pad;

use crate::wire_bundle::ClaimRequest;

/// A validated ticket's canonical enrollment parameters.
pub struct StagedTicket {
    /// The auth domain name.
    pub domain: String,
    /// The invitee label.
    pub user: String,
    /// The principal UID.
    pub principal_uid: u64,
    /// The full-width groups the invite grants.
    pub groups: IdSet64,
    /// The Unix expiry.
    pub expires_unix: u64,
    /// What the certificate makes its holder.
    pub role: TicketRole,
    /// One-time invitation token.
    pub token: [u8; 32],
    /// Issuer-signed beacon Ed25519 key.
    pub beacon_pub: [u8; 32],
    /// Gateway dial string embedded in the canonical QR.
    pub gateway_dial: String,
    /// Enrollment claim endpoint embedded in the canonical QR.
    pub enroll_endpoint: String,
}

impl Drop for StagedTicket {
    fn drop(&mut self) {
        self.token.fill(0);
        core::hint::black_box(&self.token);
    }
}

/// The kind of certificate a ticket redeems for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TicketRole {
    /// `NODE | USER`: a person, `principal_uid` naming them.
    User,
    /// `NODE` alone: a machine, unattended at boot.
    Node,
}

impl TicketRole {
    /// Parse a ticket's `role=` value.
    pub fn parse(s: &str) -> Option<TicketRole> {
        match s {
            "user" => Some(TicketRole::User),
            "node" => Some(TicketRole::Node),
            _ => None,
        }
    }
}

/// A directory of staged one-time tickets.
#[derive(Clone, Debug)]
pub struct TicketStore {
    invites_dir: PathBuf,
}

impl TicketStore {
    /// A store rooted at `invites_dir`.
    pub fn new(invites_dir: impl Into<PathBuf>) -> Self {
        Self { invites_dir: invites_dir.into() }
    }

    /// The store's directory.
    pub fn invites_dir(&self) -> &Path {
        &self.invites_dir
    }

    /// Redeem `req` exactly once.
    pub fn redeem_ticket_once(
        &self,
        req: &ClaimRequest,
        now_unix: u64,
    ) -> Result<StagedTicket, &'static str> {
        self.redeem_with_psk_pad(req, now_unix).map(|(ticket, _)| ticket)
    }

    /// Redeem once and return the PSK wrapping pad for this claim.
    pub fn redeem_with_psk_pad(
        &self,
        req: &ClaimRequest,
        now_unix: u64,
    ) -> Result<(StagedTicket, [u8; 32]), &'static str> {
        let id_hex = hex_encode(&req.ticket_id);
        let src_path = self.invites_dir.join(format!("{id_hex}.ticket"));
        let lock_path = self.invites_dir.join(format!("{id_hex}.claiming"));

        fs::rename(&src_path, &lock_path)
            .map_err(|_| "ticket unknown, expired, or already claimed")?;

        let result = self.verify_locked_ticket(&lock_path, req, now_unix);

        if let Ok(meta) = fs::metadata(&lock_path) {
            let zeros = vec![0u8; (meta.len() as usize).min(4096)];
            let _ = fs::write(&lock_path, &zeros);
        }
        let _ = fs::remove_file(&lock_path);
        result
    }

    fn verify_locked_ticket(
        &self,
        lock_path: &Path,
        req: &ClaimRequest,
        now_unix: u64,
    ) -> Result<(StagedTicket, [u8; 32]), &'static str> {
        let mut content =
            fs::read_to_string(lock_path).map_err(|_| "failed reading locked ticket")?;

        let mut domain = None;
        let mut user = None;
        let mut uid = None;
        let mut groups = None;
        let mut expires_unix = None;
        let mut role = Some(TicketRole::User);
        let mut raw_token = [0u8; 32];
        let mut has_token = false;
        let mut beacon_pub = None;
        let mut gateway_dial = None;
        let mut enroll_endpoint = None;
        let mut parse_err = None;

        for line in content.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "domain" => domain = Some(v.trim().to_string()),
                "user" => user = Some(v.trim().to_string()),
                "uid" => uid = v.trim().parse::<u64>().ok(),
                "groups" => groups = parse_groups(v.trim()),
                "expires_unix" => expires_unix = v.trim().parse::<u64>().ok(),
                "role" => role = TicketRole::parse(v.trim()),
                "token" => match decode_hex_32(v.trim()) {
                    Ok(tok) => {
                        raw_token = tok;
                        has_token = true;
                    }
                    Err(e) => {
                        parse_err = Some(e);
                        break;
                    }
                },
                "beacon_pub" => match decode_hex_32(v.trim()) {
                    Ok(pubkey) => beacon_pub = Some(pubkey),
                    Err(e) => {
                        parse_err = Some(e);
                        break;
                    }
                },
                "gateway_dial" => gateway_dial = Some(v.trim().to_string()),
                "enroll_endpoint" => enroll_endpoint = Some(v.trim().to_string()),
                _ => {}
            }
        }

        let zeros = "\0".repeat(content.len());
        content.replace_range(.., &zeros);
        core::hint::black_box(content.as_bytes());
        content.clear();

        let res = (|| {
            if let Some(e) = parse_err {
                return Err(e);
            }
            if !has_token {
                return Err("corrupt ticket: missing token key");
            }
            let role = role.ok_or("corrupt ticket: unknown role")?;

            let mut id_hasher = Blake3::new();
            id_hasher.update(b"r9 invite id");
            id_hasher.update(&raw_token);
            let derived = id_hasher.finalize();
            if !ct_eq(&derived[..16], &req.ticket_id) {
                return Err("ticket_id binding mismatch");
            }

            let exp = expires_unix.ok_or("corrupt ticket: missing expires_unix")?;
            if now_unix > exp {
                return Err("enrollment ticket expired");
            }

            let mut expected_mac = blake3_keyed(&raw_token, &req.static_x25519_pub);
            let mac_ok = ct_eq(&expected_mac, &req.claim_mac);
            expected_mac.fill(0);
            core::hint::black_box(&expected_mac);
            if !mac_ok {
                return Err("claim MAC verification failed");
            }

            let domain_name = domain.ok_or("missing domain")?;
            if domain_name.is_empty() || Domain::from_name(&domain_name).0 == [0; 16] {
                return Err("bad ticket domain");
            }
            let groups = groups.ok_or("missing groups")?;
            let len = groups.encoded_len().map_err(|_| "groups limit")?;
            let mut frame = vec![0; len];
            groups.encode_into(&mut frame).map_err(|_| "groups limit")?;
            let groups = IdSet64::decode_exact(&frame, crypto::identity::GROUP_LIMITS)
                .map_err(|_| "noncanonical groups")?;
            let principal_uid = uid.ok_or("missing uid")?;
            if role == TicketRole::User && principal_uid == 0 {
                return Err("a user ticket needs a nonzero uid");
            }
            let pad = psk_wrap_pad(&raw_token, &req.static_x25519_pub);
            let ticket = StagedTicket {
                domain: domain_name,
                user: user.ok_or("missing user")?,
                principal_uid,
                groups,
                expires_unix: exp,
                role,
                token: raw_token,
                beacon_pub: beacon_pub.ok_or("missing beacon_pub")?,
                gateway_dial: gateway_dial.ok_or("missing gateway_dial")?,
                enroll_endpoint: enroll_endpoint.ok_or("missing enroll_endpoint")?,
            };
            Ok((ticket, pad))
        })();

        raw_token.fill(0);
        core::hint::black_box(&raw_token);
        res
    }
}

fn parse_groups(s: &str) -> Option<IdSet64> {
    if s.is_empty() {
        return Some(IdSet64::new());
    }
    let mut ids = Vec::new();
    for token in s.split(',') {
        let token = token.trim();
        let id = if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).ok()?
        } else {
            token.parse::<u64>().ok()?
        };
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    IdSet64::from_sorted_unique(&ids).ok()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b) {
        acc |= x ^ y;
    }
    acc == 0
}

fn decode_hex_32(hex: &str) -> Result<[u8; 32], &'static str> {
    if hex.len() != 64 {
        return Err("expected 64-char hex string");
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        out[i] = (nibble(bytes[2 * i])? << 4) | nibble(bytes[2 * i + 1])?;
    }
    Ok(out)
}

fn nibble(c: u8) -> Result<u8, &'static str> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err("invalid hex digit"),
    }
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
    use crypto::mac::blake3_keyed;

    const TOKEN: [u8; 32] = [0xA5; 32];
    const PEER: [u8; 32] = [0x42; 32];

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("r9-enrollsrv-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ticket_id(token: &[u8; 32]) -> [u8; 16] {
        let mut hasher = Blake3::new();
        hasher.update(b"r9 invite id");
        hasher.update(token);
        let digest = hasher.finalize();
        let mut out = [0u8; 16];
        out.copy_from_slice(&digest[..16]);
        out
    }

    fn stage(dir: &Path, token: &[u8; 32], expires: u64) {
        let id = hex_encode(&ticket_id(token));
        let record = format!(
            "domain=lab.r9\nuser=alice\nuid=1001\nrole=user\ngroups=5,64,4294967297\nexpires_unix={expires}\ntoken={}\nbeacon_pub={}\ngateway_dial=tcp!10.0.0.1!564\nenroll_endpoint=tcp!10.0.0.2!5640\n",
            hex_encode(token),
            hex_encode(&[0x77; 32]),
        );
        fs::write(dir.join(format!("{id}.ticket")), record).unwrap();
    }

    fn request(token: &[u8; 32], peer: &[u8; 32], mac: &[u8; 32]) -> ClaimRequest {
        ClaimRequest { ticket_id: ticket_id(token), static_x25519_pub: *peer, claim_mac: *mac }
    }

    #[test]
    fn redeem_once_succeeds_and_replay_fails() {
        let dir = scratch("once");
        stage(&dir, &TOKEN, 1_000);
        let store = TicketStore::new(&dir);
        let mac = blake3_keyed(&TOKEN, &PEER);
        let req = request(&TOKEN, &PEER, &mac);

        let ticket = store.redeem_ticket_once(&req, 500).expect("redeem");
        assert_eq!(ticket.domain, "lab.r9");
        assert_eq!(ticket.principal_uid, 1001);
        assert_eq!(ticket.groups.len(), 3);
        assert!(ticket.groups.contains(64));
        assert!(ticket.groups.contains(4_294_967_297));
        assert_eq!(ticket.expires_unix, 1_000);
        assert_eq!(ticket.beacon_pub, [0x77; 32]);
        assert!(!dir.join(format!("{}.ticket", hex_encode(&ticket_id(&TOKEN)))).exists());
        assert_eq!(
            store.redeem_ticket_once(&req, 500).err(),
            Some("ticket unknown, expired, or already claimed")
        );
    }

    #[test]
    fn wrong_mac_burns_the_ticket() {
        let dir = scratch("wrong-mac");
        stage(&dir, &TOKEN, 1_000);
        let store = TicketStore::new(&dir);
        let req = request(&TOKEN, &PEER, &[0u8; 32]);
        assert_eq!(
            store.redeem_ticket_once(&req, 500).err(),
            Some("claim MAC verification failed")
        );
        assert!(!dir.join(format!("{}.ticket", hex_encode(&ticket_id(&TOKEN)))).exists());
        assert!(!dir.join(format!("{}.claiming", hex_encode(&ticket_id(&TOKEN)))).exists());
    }

    #[test]
    fn expired_ticket_is_refused_and_burned() {
        let dir = scratch("expired");
        stage(&dir, &TOKEN, 1_000);
        let store = TicketStore::new(&dir);
        let mac = blake3_keyed(&TOKEN, &PEER);
        let req = request(&TOKEN, &PEER, &mac);
        assert_eq!(
            store.redeem_ticket_once(&req, 1_001).err(),
            Some("enrollment ticket expired")
        );
    }
}
