//! IS-0 reference bytes, independent of the future production readers and writers.

#[path = "../../ds/vectors/idset64.rs"]
mod idset64;

#[path = "identity_envelopes/v2.rs"]
mod v2;

#[path = "identity_envelopes/revocation.rs"]
mod revocation;

use crypto::key::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crypto::mac::{Blake3, blake3_hash, hash_auth_domain, node_id_from_pubkey};

const DOMAIN: &str = "vectors.test";
const ISSUER: [u8; 16] = [0x11; 16];
const TEST_SEED: [u8; 32] = [0x42; 32];
const BEACON_SEED: [u8; 32] = [0x44; 32];
const CERT_LABEL: &[u8] = b"r9 mesh cert\0";
const CRL_LABEL: &[u8] = b"r9 mesh crl\0";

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
    cert[4] = 0;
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
    cert[144..176].copy_from_slice(&DalekEd25519.pubkey_from_seed(&BEACON_SEED));
    let signature = DalekEd25519.sign(&TEST_SEED, CERT_LABEL, &cert[..192]);
    cert[192..].copy_from_slice(&signature);
    let mut bytes = b"R9CRED\0\0".to_vec();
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
    header[..8].copy_from_slice(b"R9CRL\0\0\0");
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
    assert_eq!(&credential[..8], b"R9CRED\0\0");
    assert_eq!(&credential[16..20], b"R9MC");
    assert_eq!(credential[16 + 4], 0);
    assert_eq!(&credential[16 + 144..16 + 176], &DalekEd25519.pubkey_from_seed(&BEACON_SEED));
    assert_eq!(&credential[16 + 176..16 + 192], &[0; 16]);
    assert_eq!(&crl[..8], b"R9CRL\0\0\0");
    check_signature(CERT_LABEL, &credential[16..], 192);
    check_signature(CRL_LABEL, &crl, 112);
    assert_eq!(
        blake3::hash(&credential).to_hex().as_str(),
        "82fe7cef65936c9b3c0a9268c73ef640f4fb5652abfdf9f3b2ac091cb4c49954"
    );
    assert_eq!(
        blake3::hash(&crl).to_hex().as_str(),
        "bad4c012291272f71b913f03131df2ef5e2479c3022ef03efd587b03c67bd3ce"
    );
}

fn enrollment_file() -> Vec<u8> {
    let vectors = idset64::vectors();
    let empty = &vectors.iter().find(|v| v.name == "empty").unwrap().wire;
    let user = direct_credential(empty, 1, Some(1001));
    let edge = direct_credential(empty, 2, None);
    let root = DalekEd25519.pubkey_from_seed(&TEST_SEED);
    let mut file = b"R9ENROL\0".to_vec();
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
    file
}

fn offline_qr(file: &[u8]) -> Vec<u8> {
    let root = DalekEd25519.pubkey_from_seed(&TEST_SEED);
    let mut qr = b"R9QR\0\x02\x07\x00".to_vec();
    qr.extend(ISSUER);
    qr.extend(root);
    for text in [DOMAIN, "tcp!edge.test!17010"] {
        qr.push(u8::try_from(text.len()).unwrap());
        qr.extend(text.as_bytes());
    }
    qr.extend(u32::try_from(file.len()).unwrap().to_le_bytes());
    qr.extend(commit(&[b"r9 enrollment file\0", file]));
    qr
}

#[test]
fn offline_file_and_verification_qr() {
    let file = enrollment_file();
    let qr = offline_qr(&file);
    let beacon = DalekEd25519.pubkey_from_seed(&BEACON_SEED);
    for (at, flags) in [(96 + 16, 3u8), (400 + 16, 1u8)] {
        let cert = &file[at..at + 256];
        assert_eq!(&cert[..4], b"R9MC");
        assert_eq!(cert[4], 0);
        assert_eq!(cert[5], flags);
        assert_eq!(&cert[144..176], &beacon);
        assert_eq!(&cert[176..192], &[0; 16]);
    }
    let uri_bytes = |n: usize| "r9enroll://".len() + (n * 4).div_ceil(3);
    assert_eq!(file.len(), 704);
    assert_eq!(&file[..8], b"R9ENROL\0");
    assert_eq!(&qr[..5], b"R9QR\0");
    assert_eq!(&qr[qr.len() - 32..], &commit(&[b"r9 enrollment file\0", &file]));
    assert!(uri_bytes(file.len()) > 666);
    assert!(uri_bytes(qr.len()) <= 666);
    assert_eq!(uri_bytes(qr.len()), 178);
    assert_eq!(
        blake3::hash(&file).to_hex().as_str(),
        "cb40e1956d5611f49f2fcb7ec0c9aac166a752a78b493289fee5c39f9c7f9c88"
    );
    assert_eq!(
        blake3::hash(&qr).to_hex().as_str(),
        "39e8c9c5f814e3af5416321ef9435019f5afef4d48be41ae6a2315cfdffce1b0"
    );
}

#[test]
fn old_enrollment_qr_uri_and_confirmation_encodings_are_rejected() {
    let file = enrollment_file();
    let qr = offline_qr(&file);
    let canonical_file_magic = |bytes: &[u8]| bytes.len() >= 8 && &bytes[..8] == b"R9ENROL\0";
    let canonical_qr_magic = |bytes: &[u8]| bytes.len() >= 5 && &bytes[..5] == b"R9QR\0";
    let canonical_uri = |uri: &str| {
        uri.strip_prefix("r9enroll://").is_some_and(|payload| {
            !payload.is_empty()
                && payload.len() <= 655
                && payload.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
    };
    assert!(canonical_file_magic(&file));
    assert!(canonical_qr_magic(&qr));
    assert!(canonical_uri("r9enroll://AAAA"));
    assert!(!canonical_uri("r9enroll://v1/AAAA"));
    assert!(!canonical_uri("r9enroll://v2/AAAA"));
    assert!(!canonical_uri("r9enroll://v1/"));
    assert!(!canonical_uri("r9enroll://v2/"));
    let mut old_file = file.clone();
    old_file[..8].copy_from_slice(b"R9ENROL2");
    assert!(!canonical_file_magic(&old_file));
    let mut old_qr = qr;
    old_qr[..5].copy_from_slice(b"R9QR2");
    assert!(!canonical_qr_magic(&old_qr));
    assert_ne!(
        commit(&[b"r9 enrollment file v2\0", &file]),
        commit(&[b"r9 enrollment file\0", &file])
    );
    let key = [0x66; 32];
    let mut pop = [0u8; 100];
    pop[..8].copy_from_slice(b"R9POP\0\0\0");
    pop[8..24].copy_from_slice(&hash_auth_domain(DOMAIN));
    pop[24..40].copy_from_slice(&ISSUER);
    pop[40..48].copy_from_slice(&42u64.to_le_bytes());
    pop[48..56].copy_from_slice(&1001u64.to_le_bytes());
    pop[56..58].copy_from_slice(&5u16.to_le_bytes());
    pop[64..80].copy_from_slice(&[7; 16]);
    let mac =
        crypto::mac::blake3_keyed(&key, &[b"r9 pop confirm\0".as_slice(), &pop[..80]].concat());
    pop[80..].copy_from_slice(&mac[..20]);
    let canonical_pop = |bytes: &[u8]| {
        bytes.len() == 100
            && &bytes[..8] == b"R9POP\0\0\0"
            && bytes[58..64] == [0; 6]
            && crypto::mac::verify_keyed(
                &key,
                &[b"r9 pop confirm\0".as_slice(), &bytes[..80]].concat(),
                &bytes[80..],
            )
            .is_ok()
    };
    assert!(canonical_pop(&pop));
    let mut old_pop = pop;
    old_pop[..8].copy_from_slice(b"R9POP002");
    assert!(!canonical_pop(&old_pop));
    let mut old_confirm = pop;
    let old_mac =
        crypto::mac::blake3_keyed(&key, &[b"r9 pop confirm v2\0".as_slice(), &pop[..80]].concat());
    old_confirm[80..].copy_from_slice(&old_mac[..20]);
    assert!(!canonical_pop(&old_confirm));
    let mut legacy_confirm = pop;
    let legacy_mac =
        crypto::mac::blake3_keyed(&key, &[b"r9 pop confirm".as_slice(), &pop[..80]].concat());
    legacy_confirm[80..].copy_from_slice(&legacy_mac[..20]);
    assert!(!canonical_pop(&legacy_confirm));
    let canonical_confirm_label =
        |label: &[u8]| matches!(label, b"r9 pop confirm\0" | b"r9 host issuance approval\0");
    assert!(canonical_confirm_label(b"r9 pop confirm\0"));
    assert!(canonical_confirm_label(b"r9 host issuance approval\0"));
    assert!(!canonical_confirm_label(b"r9 pop confirm v2\0"));
    assert!(!canonical_confirm_label(b"r9 pop confirm"));
    assert!(!canonical_confirm_label(b"r9 host issuance approval v2\0"));
}

#[test]
fn canonical_directory_envelope_and_old_rejection() {
    use crypto::identity::directory::{
        self, Error as DirectoryError, HEADER_LEN, VerifiedDirectory,
    };
    use crypto::identity::{AuthorityKey, Domain, IssuerId, KeyId, RootPin};
    let root = RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            kid: KeyId::new(7).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&TEST_SEED),
        },
    };
    let body = b"1:alice::\n";
    let sig = directory::sign(&root, 1, body, &TEST_SEED).unwrap();
    assert_eq!(&sig[..4], b"R9US");
    assert_eq!(sig[4], 0);
    assert_eq!(sig[5], 0);
    assert_eq!(&sig[6..8], &7u16.to_le_bytes());
    assert_eq!(&sig[8..16], &1u64.to_le_bytes());
    let signature: [u8; 64] = sig[96..HEADER_LEN].try_into().unwrap();
    assert!(DalekEd25519.verify_strict(
        &root.key.ed25519_pub,
        b"r9 mesh users sig\0",
        &sig[..96],
        &signature,
    ));
    assert!(VerifiedDirectory::verify(&sig, body, &root, 1).is_ok());
    for version in [1, 2, 255] {
        let mut old_version = sig;
        old_version[4] = version;
        assert_eq!(
            VerifiedDirectory::verify(&old_version, body, &root, 1).err(),
            Some(DirectoryError::Unsupported)
        );
    }
    let mut old_label = sig;
    let tbs = old_label[..96].to_vec();
    let signature = DalekEd25519.sign(&TEST_SEED, b"r9 mesh users sig v2\0", &tbs);
    old_label[96..].copy_from_slice(&signature);
    assert_eq!(
        VerifiedDirectory::verify(&old_label, body, &root, 1).err(),
        Some(DirectoryError::Signature)
    );
}
