//! IS-0 reference bytes, independent of the future production readers and writers.

#[path = "../../ds/vectors/idset64.rs"]
mod idset64;

#[path = "identity_envelopes/v2.rs"]
mod v2;

#[path = "identity_envelopes/revocation.rs"]
mod revocation;

use crypto::cert::{DalekEd25519, Ed25519Signer, Ed25519Verifier, hash_auth_domain};
use crypto::mac::{Blake3, blake3_hash};
use crypto::noise_ik::node_id_from_pubkey;

const DOMAIN: &str = "vectors.test";
const ISSUER: [u8; 16] = [0x11; 16];
const TEST_SEED: [u8; 32] = [0x42; 32];
const CERT_LABEL: &[u8] = b"r9 mesh cert v2\0";
const CRL_LABEL: &[u8] = b"r9 mesh crl v2\0";

fn commit(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Blake3::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize()
}

fn check_signature(label: &[u8], bytes: &[u8], end: usize) {
    let public = DalekEd25519.pubkey_from_seed(&TEST_SEED);
    let signature = bytes[end..end + 64].try_into().unwrap();
    assert!(DalekEd25519.verify_strict(&public, label, &bytes[..end], &signature));
}

fn direct_credential(groups: &[u8], serial: u64, uid: Option<u64>) -> Vec<u8> {
    let domain = hash_auth_domain(DOMAIN);
    let mut public = [0u8; 32];
    public[0] = if uid.is_some() { 9 } else { 10 };
    let mut cert = [0u8; 256];
    cert[..4].copy_from_slice(b"R9MC");
    cert[4] = 2;
    cert[5] = if uid.is_some() { 3 } else { 1 };
    cert[6..8].copy_from_slice(&7u16.to_le_bytes());
    cert[10..12].copy_from_slice(&1u16.to_le_bytes());
    cert[12..14].copy_from_slice(&100u16.to_le_bytes());
    cert[16..32].copy_from_slice(&domain);
    cert[32..48].copy_from_slice(&ISSUER);
    cert[48..56].copy_from_slice(&serial.to_le_bytes());
    cert[56..64].copy_from_slice(&uid.unwrap_or_default().to_le_bytes());
    cert[64..80].copy_from_slice(&node_id_from_pubkey(&public));
    cert[80..112].copy_from_slice(&public);
    cert[112..144].copy_from_slice(&commit(&[b"r9 mesh groups\0", &domain, groups]));
    let signature = DalekEd25519.sign(&TEST_SEED, CERT_LABEL, &cert[..192]);
    cert[192..].copy_from_slice(&signature);
    let mut bytes = b"R9CRED02".to_vec();
    bytes.extend(u32::try_from(16 + cert.len() + groups.len()).unwrap().to_le_bytes());
    bytes.extend([1, 0, 0, 0]);
    bytes.extend(cert);
    bytes.extend(groups);
    bytes
}

fn domain_crl(uids: &[u8], serials: &[u8]) -> Vec<u8> {
    let mut body = uids.to_vec();
    for issuer in [ISSUER, [0x22; 16]] {
        body.extend(issuer);
        body.extend(serials);
    }
    let mut header = [0u8; 176];
    header[..8].copy_from_slice(b"R9CRL002");
    header[8..12].copy_from_slice(&u32::try_from(176 + body.len()).unwrap().to_le_bytes());
    header[12..14].copy_from_slice(&7u16.to_le_bytes());
    header[16..32].copy_from_slice(&hash_auth_domain(DOMAIN));
    header[32..48].copy_from_slice(&ISSUER);
    header[48..56].copy_from_slice(&9u64.to_le_bytes());
    header[56..58].copy_from_slice(&1u16.to_le_bytes());
    header[58..60].copy_from_slice(&5u16.to_le_bytes());
    header[60..64].copy_from_slice(&2u32.to_le_bytes());
    header[64..68].copy_from_slice(&u32::try_from(uids.len()).unwrap().to_le_bytes());
    header[80..112].copy_from_slice(&blake3_hash(&body));
    let signature = DalekEd25519.sign(&TEST_SEED, CRL_LABEL, &header[..112]);
    header[112..].copy_from_slice(&signature);
    [header.as_slice(), &body].concat()
}

#[test]
fn signed_envelope_vectors() {
    let vectors = idset64::vectors();
    let get = |name: &str| vectors.iter().find(|v| v.name == name).unwrap();
    let groups = get("groups");
    assert!(groups.ids.contains(&0x1_0000_0001));
    let credential = direct_credential(&groups.wire, 0x1_0000_002a, Some(0x20_0000_0000_0001));
    let crl = domain_crl(&get("empty").wire, &get("max").wire);
    assert_eq!((credential.len(), crl.len()), (346, 340));
    check_signature(CERT_LABEL, &credential[16..], 192);
    check_signature(CRL_LABEL, &crl, 112);
    assert_eq!(
        blake3::hash(&credential).to_hex().as_str(),
        "fa05a9a8ce7194725478fe93f441e44e5e345e304e0a24a3dc33be97afcb6820"
    );
    assert_eq!(
        blake3::hash(&crl).to_hex().as_str(),
        "da7e20b35dbc2bfab3d8a6430a26f8b8821b058f3cdf837aae78ba4e2159bed0"
    );
}

#[test]
fn offline_file_and_verification_qr() {
    let vectors = idset64::vectors();
    let empty = &vectors.iter().find(|v| v.name == "empty").unwrap().wire;
    let user = direct_credential(empty, 1, Some(1001));
    let edge = direct_credential(empty, 2, None);
    let root = DalekEd25519.pubkey_from_seed(&TEST_SEED);
    let mut file = b"R9ENROL2".to_vec();
    file.extend(704u32.to_le_bytes());
    file.extend([0, 0, 7, 0, 5, 0, 0, 0]);
    file.extend(304u32.to_le_bytes());
    file.extend(304u32.to_le_bytes());
    file.extend([0; 4]);
    file.extend(hash_auth_domain(DOMAIN));
    file.extend(ISSUER);
    file.extend(root);
    file.extend(user);
    file.extend(edge);

    let mut qr = b"R9QR2\x02\x07\x00".to_vec();
    qr.extend(ISSUER);
    qr.extend(root);
    for text in [DOMAIN, "tcp!edge.test!17010"] {
        qr.push(u8::try_from(text.len()).unwrap());
        qr.extend(text.as_bytes());
    }
    qr.extend(704u32.to_le_bytes());
    qr.extend(commit(&[b"r9 enrollment file v2\0", &file]));
    let uri_bytes = |n: usize| "r9enroll://v2/".len() + (n * 4).div_ceil(3);
    assert_eq!(file.len(), 704);
    assert!(uri_bytes(file.len()) > 666);
    assert!(uri_bytes(qr.len()) <= 666);
    assert_eq!(uri_bytes(qr.len()), 181);
    assert_eq!(
        blake3::hash(&file).to_hex().as_str(),
        "7216718f7b868d334e4a6cfe103eb135dd6e8219082a29d0a9a21bafadd3f74e"
    );
    assert_eq!(
        blake3::hash(&qr).to_hex().as_str(),
        "5e89e80598d6a3cfbea3b902f24522640b7b32c0bd1abd50238e41f25c7b27d3"
    );
}
