//! The fixed-size enrollment wire formats: `ClaimRequest`, `EnrollBundle`
//! (`R9EB1`) and `PopProofRecord` (`R9PP`).
//!
//! `docs/enrollsrv-claim-responder-design.md` §3.

#![forbid(unsafe_code)]

use crypto::cert::{CertError, MESH_CERT_LEN, MeshCert};
use crypto::mac::blake3_keyed;

/// A claim request is exactly 80 bytes.
pub const CLAIM_REQ_LEN: usize = 80;
/// The bundle magic.
pub const ENROLL_BUNDLE_MAGIC: [u8; 5] = *b"R9EB1";
/// A flat leaf bundle is exactly 500 bytes.
pub const ENROLL_BUNDLE_LEN: usize = 500;
/// A delegated bundle appends the sub-authority signing key: 532 bytes.
pub const ENROLL_BUNDLE_LEN_WITH_SUBCA: usize = 532;
/// The bundle's `HAS_SUBCA` flag.
pub const BUNDLE_FLAG_HAS_SUBCA: u8 = 0x01;
/// The proof-of-possession record magic.
pub const POP_RECORD_MAGIC: [u8; 4] = *b"R9PP";
/// A proof-of-possession record is exactly 56 bytes.
pub const POP_RECORD_LEN: usize = 56;
/// The pop MAC's domain label.
pub const POP_MAC_DOMAIN: &[u8] = b"r9 pop confirm";

/// An 80-byte claim for a staged ticket.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClaimRequest {
    /// The public ticket identifier.
    pub ticket_id: [u8; 16],
    /// The invitee's fresh X25519 public key.
    pub static_x25519_pub: [u8; 32],
    /// `Keyed_BLAKE3(one_time_token, static_x25519_pub)`.
    pub claim_mac: [u8; 32],
}

impl ClaimRequest {
    /// Decode exactly 80 bytes, refusing an all-zero X25519 key before a
    /// ticket is burned.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() != CLAIM_REQ_LEN {
            return Err("claim request must be exactly 80 bytes");
        }
        let mut ticket_id = [0u8; 16];
        let mut static_x25519_pub = [0u8; 32];
        let mut claim_mac = [0u8; 32];
        ticket_id.copy_from_slice(&buf[0..16]);
        static_x25519_pub.copy_from_slice(&buf[16..48]);
        claim_mac.copy_from_slice(&buf[48..80]);
        if static_x25519_pub == [0u8; 32] {
            return Err("all-zero X25519 public key rejected");
        }
        Ok(Self { ticket_id, static_x25519_pub, claim_mac })
    }

    /// Encode the request.
    pub fn to_bytes(&self) -> [u8; CLAIM_REQ_LEN] {
        let mut out = [0u8; CLAIM_REQ_LEN];
        out[0..16].copy_from_slice(&self.ticket_id);
        out[16..48].copy_from_slice(&self.static_x25519_pub);
        out[48..80].copy_from_slice(&self.claim_mac);
        out
    }
}

/// The response bundle carrying the fresh leaf and the entry gateway.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct EnrollBundle {
    /// Whether `subca_cert` and `subca_ed25519_pub` are present.
    pub has_subca: bool,
    /// The root authority key id.
    pub ca_kid: u16,
    /// The domain epoch at issuance.
    pub current_epoch: u16,
    /// Seconds allowed for the first authenticated mount.
    pub pop_ttl_secs: u16,
    /// The root authority Ed25519 public key.
    pub ca_ed25519_pub: [u8; 32],
    /// The invitee's new certificate.
    pub user_cert: MeshCert,
    /// The delegated authority certificate, or empty for a root-signed leaf.
    pub subca_cert: MeshCert,
    /// The delegated authority's Ed25519 signing key, when present.
    pub subca_ed25519_pub: [u8; 32],
    /// The entry gateway's NODE certificate.
    pub edge_cert: MeshCert,
}

impl EnrollBundle {
    /// The wire length this bundle needs.
    pub const fn wire_len(&self) -> usize {
        if self.has_subca { ENROLL_BUNDLE_LEN_WITH_SUBCA } else { ENROLL_BUNDLE_LEN }
    }

    /// Encode the bundle; 500 bytes flat, 532 with a sub-authority.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.wire_len()];
        out[0..5].copy_from_slice(&ENROLL_BUNDLE_MAGIC);
        out[5] = if self.has_subca { BUNDLE_FLAG_HAS_SUBCA } else { 0 };
        out[6..8].copy_from_slice(&self.ca_kid.to_le_bytes());
        out[8..10].copy_from_slice(&self.current_epoch.to_le_bytes());
        out[10..12].copy_from_slice(&self.pop_ttl_secs.to_le_bytes());
        out[12..44].copy_from_slice(&self.ca_ed25519_pub);
        out[44..44 + MESH_CERT_LEN].copy_from_slice(&self.user_cert.to_bytes());
        out[196..196 + MESH_CERT_LEN].copy_from_slice(&self.subca_cert.to_bytes());
        out[348..348 + MESH_CERT_LEN].copy_from_slice(&self.edge_cert.to_bytes());
        if self.has_subca {
            out[ENROLL_BUNDLE_LEN..ENROLL_BUNDLE_LEN_WITH_SUBCA]
                .copy_from_slice(&self.subca_ed25519_pub);
        }
        out
    }

    /// Decode a flat or delegated bundle.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, CertError> {
        if buf.len() < 6 || buf[0..5] != ENROLL_BUNDLE_MAGIC {
            return Err(CertError::Truncated);
        }
        if (buf[5] & !BUNDLE_FLAG_HAS_SUBCA) != 0 {
            return Err(CertError::UnsupportedVersion(buf[5]));
        }
        let has_subca = (buf[5] & BUNDLE_FLAG_HAS_SUBCA) != 0;
        let expected = if has_subca { ENROLL_BUNDLE_LEN_WITH_SUBCA } else { ENROLL_BUNDLE_LEN };
        if buf.len() != expected {
            return Err(CertError::Truncated);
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
            subca_ed25519_pub.copy_from_slice(&buf[ENROLL_BUNDLE_LEN..]);
        }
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
        })
    }
}

/// The gateway's 56-byte proof that the invitee completed Message 1.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PopProofRecord {
    /// The leaf certificate's serial.
    pub serial_id: u32,
    /// The leaf certificate's principal UID.
    pub principal_uid: u32,
    /// The epoch at which the handshake completed.
    pub verified_at_epoch: u16,
    /// Reserved; zero.
    pub reserved: u16,
    /// The transport NodeId the gateway authenticated.
    pub node_id: [u8; 16],
    /// The truncated MAC under the gateway notification key.
    pub gateway_pop_mac: [u8; 20],
}

impl PopProofRecord {
    /// Encode the record.
    pub fn to_bytes(&self) -> [u8; POP_RECORD_LEN] {
        let mut out = [0u8; POP_RECORD_LEN];
        out[0..4].copy_from_slice(&POP_RECORD_MAGIC);
        out[4..8].copy_from_slice(&self.serial_id.to_le_bytes());
        out[8..12].copy_from_slice(&self.principal_uid.to_le_bytes());
        out[12..14].copy_from_slice(&self.verified_at_epoch.to_le_bytes());
        out[14..16].copy_from_slice(&self.reserved.to_le_bytes());
        out[16..32].copy_from_slice(&self.node_id);
        out[32..52].copy_from_slice(&self.gateway_pop_mac);
        out
    }

    /// Decode exactly 56 bytes.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() != POP_RECORD_LEN
            || buf[0..4] != POP_RECORD_MAGIC
            || buf[52..56] != [0u8; 4]
        {
            return Err("invalid PopProofRecord framing");
        }
        let serial_id = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let principal_uid = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let verified_at_epoch = u16::from_le_bytes([buf[12], buf[13]]);
        let reserved = u16::from_le_bytes([buf[14], buf[15]]);
        let mut node_id = [0u8; 16];
        node_id.copy_from_slice(&buf[16..32]);
        let mut gateway_pop_mac = [0u8; 20];
        gateway_pop_mac.copy_from_slice(&buf[32..52]);
        Ok(Self { serial_id, principal_uid, verified_at_epoch, reserved, node_id, gateway_pop_mac })
    }

    /// Compute the 20-byte MAC over the record's first 32 bytes.
    pub fn compute_mac(key: &[u8; 32], first_32_bytes: &[u8; 32]) -> [u8; 20] {
        let mut msg = [0u8; 32 + POP_MAC_DOMAIN.len()];
        msg[..POP_MAC_DOMAIN.len()].copy_from_slice(POP_MAC_DOMAIN);
        msg[POP_MAC_DOMAIN.len()..].copy_from_slice(first_32_bytes);
        let digest = blake3_keyed(key, &msg);
        let mut out = [0u8; 20];
        out.copy_from_slice(&digest[..20]);
        out
    }

    /// Verify the MAC under `key`.
    pub fn verify_mac(&self, key: &[u8; 32]) -> bool {
        let encoded = self.to_bytes();
        let mut first = [0u8; 32];
        first.copy_from_slice(&encoded[..32]);
        let expected = Self::compute_mac(key, &first);
        let mut acc = 0u8;
        for (a, b) in expected.iter().zip(self.gateway_pop_mac.iter()) {
            acc |= a ^ b;
        }
        acc == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{CertFlags, DalekEd25519, MESH_CERT_VERSION, hash_auth_domain};
    use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

    fn cert(seed: u8, flags: u8, serial: u32, uid: u32) -> MeshCert {
        let public = X25519.pubkey_from_secret(&[seed; 32]);
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.domain_hash = hash_auth_domain("lab.r9");
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
        cert
    }

    #[test]
    fn claim_request_round_trips_and_rejects_zero_key() {
        let req = ClaimRequest {
            ticket_id: [0x11; 16],
            static_x25519_pub: [0x22; 32],
            claim_mac: [0x33; 32],
        };
        let bytes = req.to_bytes();
        assert_eq!(bytes.len(), CLAIM_REQ_LEN);
        assert_eq!(ClaimRequest::from_bytes(&bytes), Ok(req));
        let mut zero = bytes;
        zero[16..48].fill(0);
        assert_eq!(ClaimRequest::from_bytes(&zero), Err("all-zero X25519 public key rejected"));
        assert_eq!(
            ClaimRequest::from_bytes(&bytes[..79]),
            Err("claim request must be exactly 80 bytes")
        );
    }

    #[test]
    fn flat_bundle_round_trips_at_500_bytes() {
        let bundle = EnrollBundle {
            has_subca: false,
            ca_kid: 1,
            current_epoch: 1,
            pop_ttl_secs: 120,
            ca_ed25519_pub: [0x11; 32],
            user_cert: cert(0x41, CertFlags::NODE | CertFlags::USER, 1001, 1001),
            subca_cert: MeshCert::empty(),
            subca_ed25519_pub: [0u8; 32],
            edge_cert: cert(0x42, CertFlags::NODE, 7, 0),
        };
        let bytes = bundle.to_bytes();
        assert_eq!(bytes.len(), ENROLL_BUNDLE_LEN);
        assert_eq!(&bytes[..5], &ENROLL_BUNDLE_MAGIC);
        assert_eq!(decode_bundle(&bytes), bundle);
    }

    #[test]
    fn delegated_bundle_round_trips_at_532_bytes() {
        let bundle = EnrollBundle {
            has_subca: true,
            ca_kid: 1,
            current_epoch: 1,
            pop_ttl_secs: 120,
            ca_ed25519_pub: [0x11; 32],
            user_cert: cert(0x41, CertFlags::NODE | CertFlags::USER, 1001, 1001),
            subca_cert: cert(0x43, CertFlags::AUTHORITY, 502, 502),
            subca_ed25519_pub: [0x44; 32],
            edge_cert: cert(0x42, CertFlags::NODE, 7, 0),
        };
        let bytes = bundle.to_bytes();
        assert_eq!(bytes.len(), ENROLL_BUNDLE_LEN_WITH_SUBCA);
        assert_eq!(EnrollBundle::from_bytes(&bytes), Ok(bundle));
        assert_eq!(&bytes[ENROLL_BUNDLE_LEN..], &[0x44; 32]);
    }

    #[test]
    fn pop_record_round_trips_and_mac_verifies() {
        let key = [0x55; 32];
        let mut record = PopProofRecord {
            serial_id: 1001,
            principal_uid: 1001,
            verified_at_epoch: 3,
            reserved: 0,
            node_id: [0x66; 16],
            gateway_pop_mac: [0u8; 20],
        };
        let encoded = record.to_bytes();
        let mut first = [0u8; 32];
        first.copy_from_slice(&encoded[..32]);
        record.gateway_pop_mac = PopProofRecord::compute_mac(&key, &first);
        let bytes = record.to_bytes();
        let back = PopProofRecord::from_bytes(&bytes).expect("decode");
        assert_eq!(back, record);
        assert!(back.verify_mac(&key));
        assert!(!back.verify_mac(&[0x56; 32]));

        let mut trailing_junk = bytes;
        trailing_junk[55] = 1;
        assert!(PopProofRecord::from_bytes(&trailing_junk).is_err());

        let bundle = EnrollBundle {
            has_subca: false,
            ca_kid: 1,
            current_epoch: 1,
            pop_ttl_secs: 120,
            ca_ed25519_pub: [0x11; 32],
            user_cert: cert(0x41, CertFlags::NODE | CertFlags::USER, 1001, 1001),
            subca_cert: MeshCert::empty(),
            subca_ed25519_pub: [0u8; 32],
            edge_cert: cert(0x42, CertFlags::NODE, 7, 0),
        };
        let mut bad_flags = bundle.to_bytes();
        bad_flags[5] = 0x80;
        assert!(EnrollBundle::from_bytes(&bad_flags).is_err());
    }

    fn decode_bundle(bytes: &[u8]) -> EnrollBundle {
        EnrollBundle::from_bytes(bytes).expect("decode")
    }
}
