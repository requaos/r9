//! Host pins for the Ed25519 `MeshCert` and the signed CRL envelope
//! (`docs/meshcerts_roaringbitmap_crl_integration.md` §§1–2).

use crypto::cert::{
    CertError, CertFlags, CrlChecker, DalekEd25519, Ed25519Signer, MESH_CERT_LEN,
    MESH_CERT_VERSION, MeshCert, SIGNED_CRL_HDR_LEN, SIGNED_CRL_MAGIC, SIGNED_CRL_VERSION,
    SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

const AUTHORITY_SEED: [u8; 32] = [0x11; 32];
const OTHER_SEED: [u8; 32] = [0x22; 32];
const DOMAIN: &str = "example.dom";

fn authority_pub() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&AUTHORITY_SEED)
}

fn x25519_pub(seed: u8) -> [u8; 32] {
    X25519.pubkey_from_secret(&[seed; 32])
}

fn make_cert(
    static_pub: [u8; 32],
    seed: [u8; 32],
    flags: u8,
    serial: u32,
    uid: u32,
    valid_from: u16,
    expires: u16,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = valid_from.to_le_bytes();
    cert.expires_epoch_le = expires.to_le_bytes();
    cert.issuer_key_id_le = 0x0102u16.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = 0x0000_0000_0000_0003u64.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOMAIN);
    cert.node_id = node_id_from_pubkey(&static_pub);
    cert.static_x25519_pub = static_pub;
    cert.sign_in_place(&DalekEd25519, &seed);
    cert
}

struct Crl {
    floor: u16,
    serial: Option<u32>,
    uid: Option<u32>,
}

impl CrlChecker for Crl {
    fn min_valid_epoch(&self) -> u16 {
        self.floor
    }
    fn is_serial_revoked(&self, serial_id: u32) -> bool {
        self.serial == Some(serial_id)
    }
    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.uid == Some(principal_uid)
    }
}

#[test]
fn mesh_cert_layout_is_152_bytes_and_round_trips() {
    assert_eq!(MESH_CERT_LEN, 152);
    let cert = make_cert(x25519_pub(0x31), AUTHORITY_SEED, CertFlags::NODE, 7, 1001, 10, 20);
    let bytes = cert.to_bytes();
    assert_eq!(bytes.len(), 152);
    assert_eq!(&bytes[0..2], &[1, CertFlags::NODE]);
    assert_eq!(MeshCert::from_bytes(&bytes), Ok(cert));
    assert!(!cert.is_empty());
    assert!(MeshCert::empty().is_empty());
}

#[test]
fn mesh_cert_rejects_mismatched_x25519_key_and_expired_epoch() {
    let static_pub = x25519_pub(0x32);
    let cert = make_cert(static_pub, AUTHORITY_SEED, CertFlags::NODE, 7, 1001, 10, 20);
    let domain = hash_auth_domain(DOMAIN);
    let authority = authority_pub();
    let crl = Crl { floor: 0, serial: None, uid: None };

    assert_eq!(
        cert.verify(
            &DalekEd25519,
            &crl,
            &domain,
            &authority,
            CertFlags::NODE,
            15,
            Some(&static_pub)
        ),
        Ok(())
    );
    assert_eq!(
        cert.verify(
            &DalekEd25519,
            &crl,
            &domain,
            &authority,
            CertFlags::NODE,
            15,
            Some(&x25519_pub(0x33))
        ),
        Err(CertError::PublicKeyMismatch)
    );
    assert_eq!(
        cert.verify(&DalekEd25519, &crl, &domain, &authority, CertFlags::NODE, 21, None),
        Err(CertError::Expired { current: 21, expires: 20 })
    );
    assert_eq!(
        cert.verify(&DalekEd25519, &crl, &domain, &authority, CertFlags::NODE, 9, None),
        Err(CertError::NotYetValid { current: 9, valid_from: 10 })
    );
    assert_eq!(
        cert.verify(&DalekEd25519, &crl, &domain, &authority, CertFlags::AUTHORITY, 15, None),
        Err(CertError::MissingRequiredRole(CertFlags::AUTHORITY))
    );
    assert_eq!(
        cert.verify(&DalekEd25519, &crl, &domain, &x25519_pub(0x34), CertFlags::NODE, 15, None),
        Err(CertError::SignatureInvalid)
    );
    let revoked = Crl { floor: 0, serial: Some(7), uid: None };
    assert_eq!(
        cert.verify(&DalekEd25519, &revoked, &domain, &authority, CertFlags::NODE, 15, None),
        Err(CertError::RevokedSerial(7))
    );
    let revoked_uid = Crl { floor: 0, serial: None, uid: Some(1001) };
    assert_eq!(
        cert.verify(&DalekEd25519, &revoked_uid, &domain, &authority, CertFlags::NODE, 15, None),
        Err(CertError::RevokedPrincipal(1001))
    );
    let floor = Crl { floor: 11, serial: None, uid: None };
    assert_eq!(
        cert.verify(&DalekEd25519, &floor, &domain, &authority, CertFlags::NODE, 15, None),
        Err(CertError::BelowCrlEpochFloor { cert_epoch: 10, floor: 11 })
    );
}

#[test]
fn mesh_cert_delegated_authority_chain_requires_the_role() {
    let authority_cert = make_cert(
        x25519_pub(0x41),
        AUTHORITY_SEED,
        CertFlags::NODE | CertFlags::AUTHORITY,
        1,
        0,
        1,
        100,
    );
    let domain = hash_auth_domain(DOMAIN);
    let authority = authority_pub();
    let crl = Crl { floor: 0, serial: None, uid: None };
    assert_eq!(
        authority_cert.verify(
            &DalekEd25519,
            &crl,
            &domain,
            &authority,
            CertFlags::AUTHORITY,
            50,
            None
        ),
        Ok(()),
        "the authority certificate carries the delegated role"
    );

    // The authority signs a child node certificate.
    let child = make_cert(x25519_pub(0x42), AUTHORITY_SEED, CertFlags::NODE, 2, 1001, 1, 100);
    assert_eq!(
        child.verify(&DalekEd25519, &crl, &domain, &authority, CertFlags::NODE, 50, None),
        Ok(()),
        "the child's signature verifies under the authority key"
    );

    // A node certificate cannot itself authorize a child.
    let node_cert = make_cert(x25519_pub(0x43), OTHER_SEED, CertFlags::NODE, 3, 1002, 1, 100);
    assert_eq!(
        node_cert.verify(
            &DalekEd25519,
            &crl,
            &domain,
            &DalekEd25519.pubkey_from_seed(&OTHER_SEED),
            CertFlags::AUTHORITY,
            50,
            None
        ),
        Err(CertError::MissingRequiredRole(CertFlags::AUTHORITY)),
        "a non-authority signer is refused"
    );
}

#[test]
fn signed_crl_carries_the_current_epoch_under_the_signature() {
    let domain = hash_auth_domain(DOMAIN);
    let authority = authority_pub();
    let (serials, uids) = ([0x3a, 0x30, 0x00, 0x00], [0x3a, 0x30, 0x00, 0x00]);
    let header = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &AUTHORITY_SEED,
        1,
        3,
        0,
        412,
        &domain,
        &serials,
        &uids,
    );
    let mut raw = header.to_bytes().to_vec();
    raw.extend_from_slice(&serials);
    raw.extend_from_slice(&uids);
    assert_eq!(&raw[18..20], &412u16.to_le_bytes());
    let (decoded, _, _) =
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &domain, 0, |_| Some(authority))
            .expect("verifies");
    assert_eq!(decoded.current_epoch(), 412);

    let mut moved = raw.clone();
    moved[18] ^= 1;
    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &moved, &domain, 0, |_| Some(authority)),
        Err(CertError::SignatureInvalid),
        "the epoch is signed"
    );
    let mut reserved = raw.clone();
    reserved[21] = 1;
    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &reserved, &domain, 0, |_| {
            Some(authority)
        }),
        Err(CertError::CrlMagicOrVersionInvalid)
    );
    let legacy =
        SignedCrlHeader::sign(&DalekEd25519, &AUTHORITY_SEED, 1, 3, 0, &domain, &serials, &uids);
    assert_eq!(legacy.current_epoch(), 0);
}

#[test]
fn signed_crl_rejects_stale_sequence_and_tampered_roaring_body() {
    let domain = hash_auth_domain(DOMAIN);
    let authority = authority_pub();
    // Two small byte strings stand in for the serials and UIDs Roaring bodies.
    let serials = [0x3a, 0x30, 0x00, 0x00];
    let uids = [0x3a, 0x30, 0x00, 0x00];
    let header = SignedCrlHeader::sign(
        &DalekEd25519,
        &AUTHORITY_SEED,
        0x0102,
        7,
        0,
        &domain,
        &serials,
        &uids,
    );
    let mut raw = header.to_bytes().to_vec();
    raw.extend_from_slice(&serials);
    raw.extend_from_slice(&uids);
    assert_eq!(raw.len(), SIGNED_CRL_HDR_LEN + serials.len() + uids.len());
    assert_eq!(&raw[0..4], &SIGNED_CRL_MAGIC);
    assert_eq!(raw[4], SIGNED_CRL_VERSION);

    let resolve = |kid: u16| if kid == 0x0102 { Some(authority) } else { None };
    let (decoded, got_serials, got_uids) =
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &domain, 7, resolve)
            .expect("the signed CRL verifies");
    assert_eq!(decoded.crl_seq(), 7);
    assert_eq!(got_serials, &serials);
    assert_eq!(got_uids, &uids);

    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &domain, 8, resolve),
        Err(CertError::CrlStaleSequence { incoming: 7, current: 8 })
    );
    assert!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &domain, 7, |_| Some(authority))
            .is_ok(),
        "a resolver that finds the key verifies"
    );

    let mut tampered_body = raw.clone();
    let last = tampered_body.len() - 1;
    tampered_body[last] ^= 1;
    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &tampered_body, &domain, 7, resolve),
        Err(CertError::CrlBodyDigestMismatch)
    );

    let mut tampered_sig = raw.clone();
    tampered_sig[80] ^= 1;
    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &tampered_sig, &domain, 7, resolve),
        Err(CertError::SignatureInvalid)
    );

    let mut bad_magic = raw.clone();
    bad_magic[0] = b'X';
    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &bad_magic, &domain, 7, resolve),
        Err(CertError::CrlMagicOrVersionInvalid)
    );

    assert_eq!(
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &domain, 7, |_| None),
        Err(CertError::UnknownIssuerKey(0x0102))
    );
}
