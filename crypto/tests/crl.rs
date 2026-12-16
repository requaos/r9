//! Host pins for the one CRL freshness and epoch policy (`crypto::crl`,
//! login step 9): rollback refusal over real signed headers, verification
//! and the live-session re-check.

use crypto::cert::{
    CertError, CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION,
    MeshCert, RoaringSet, SignedCrlHeader, hash_auth_domain,
};
use crypto::crl::{
    Advance, CrlFloor, CrlStamp, Freshness, Rollback, decode_crl, freshness, recheck,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

const SEED: [u8; 32] = [0x11; 32];
const DOM: &str = "example.dom";

fn authority() -> InlineAuthorityDir {
    InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        delegated: None,
    }
}

fn crl(seq: u64, epoch: u16, serials: &[u32], uids: &[u32]) -> Vec<u8> {
    let s = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let u = RoaringSet::from_values(uids.iter().copied()).to_bytes();
    let h = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &SEED,
        1,
        seq,
        0,
        epoch,
        &hash_auth_domain(DOM),
        &s,
        &u,
    );
    let mut out = h.to_bytes().to_vec();
    out.extend_from_slice(&s);
    out.extend_from_slice(&u);
    out
}

fn user_cert(serial: u32, uid: u32, valid_from: u16, expires: u16) -> MeshCert {
    let static_pub = X25519.pubkey_from_secret(&[0x41; 32]);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = CertFlags::NODE | CertFlags::USER;
    cert.valid_from_epoch_le = valid_from.to_le_bytes();
    cert.expires_epoch_le = expires.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOM);
    cert.node_id = node_id_from_pubkey(&static_pub);
    cert.static_x25519_pub = static_pub;
    cert.sign_in_place(&DalekEd25519, &SEED);
    cert
}

#[test]
fn a_rolled_back_crl_is_refused_by_seq_and_by_epoch() {
    let mut floor = CrlFloor::default();
    let (_, h5) = decode_crl(&crl(5, 412, &[], &[]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(floor.admit(&h5), Ok(Advance::Newer));
    floor.raise(&h5);
    assert_eq!(floor, CrlFloor { seq: 5, epoch: 412 });
    assert_eq!(floor.admit(&h5), Ok(Advance::Same));

    let (_, h4) = decode_crl(&crl(4, 412, &[], &[]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(floor.admit(&h4), Err(Rollback::Seq { incoming: 4, accepted: 5 }));
    let (_, h6) = decode_crl(&crl(6, 411, &[], &[]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(floor.admit(&h6), Err(Rollback::Epoch { incoming: 411, accepted: 412 }));
    let (_, twin) = decode_crl(&crl(5, 413, &[], &[]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(floor.admit(&twin), Err(Rollback::Conflict { seq: 5 }));

    // decode_crl's own min_seq refuses the older sequence before parsing.
    assert_eq!(
        decode_crl(&crl(4, 412, &[], &[]), DOM, &authority(), 0, 5).unwrap_err(),
        CertError::CrlStaleSequence { incoming: 4, current: 5 }
    );
}

#[test]
fn a_tampered_or_foreign_crl_does_not_verify() {
    let mut raw = crl(5, 412, &[7], &[]);
    raw[18] ^= 1;
    assert_eq!(decode_crl(&raw, DOM, &authority(), 0, 0).unwrap_err(), CertError::SignatureInvalid);
    assert!(decode_crl(&crl(5, 412, &[7], &[]), "other.dom", &authority(), 0, 0).is_err());
}

#[test]
fn recheck_catches_revocation_and_expiry_at_the_published_epoch() {
    let cert = user_cert(77, 1000, 400, 420);
    let (clean, _) = decode_crl(&crl(5, 412, &[], &[]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(recheck(&cert, &clean, 412), Ok(()));
    let (by_serial, _) = decode_crl(&crl(6, 412, &[77], &[]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(recheck(&cert, &by_serial, 412), Err(CertError::RevokedSerial(77)));
    let (by_uid, _) = decode_crl(&crl(7, 412, &[], &[1000]), DOM, &authority(), 0, 0).unwrap();
    assert_eq!(recheck(&cert, &by_uid, 412), Err(CertError::RevokedPrincipal(1000)));
    assert_eq!(recheck(&cert, &clean, 421), Err(CertError::Expired { current: 421, expires: 420 }));
    // An unknown epoch (0) never expires a session by itself.
    assert_eq!(recheck(&cert, &clean, 0), Ok(()));
}

#[test]
fn the_stamp_of_a_verified_header_feeds_the_freshness_rule() {
    let (_, h) = decode_crl(&crl(5, 412, &[], &[]), DOM, &authority(), 0, 0).unwrap();
    let s = CrlStamp::of(&h, 1_800_000_000);
    assert_eq!(s, CrlStamp { seq: 5, epoch: 412, published_unix: 1_800_000_000 });
    assert_eq!(freshness(Some(&s), 412, 1_800_000_000 + 3600), Freshness::Fresh);
}
