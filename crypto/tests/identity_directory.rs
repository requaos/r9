use crypto::identity::directory::{self, Error, MAX_BODY, MAX_LINE, MAX_ROWS, VerifiedDirectory};
use crypto::identity::{AuthorityKey, Domain, Gid, IssuerId, KeyId, RootPin, Uid};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::{blake3_hash, hash_auth_domain};

const SEED: [u8; 32] = [0x73; 32];
const SEQ: u64 = (1 << 53) + 7;
const BODY: &[u8] = b"g4294967297:import:alice:alice,bob\n9007199254740993:bob::\n1:alice::\ng1:low::\ng0:zero::\n18446744073709551615:last::\ng18446744073709551615:end::\n";

fn root() -> RootPin {
    RootPin {
        domain: Domain::from_name("users.test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x46; 16]).unwrap(),
            kid: KeyId::new(0x4567).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

// Independent layout, including the ability to sign malformed inputs for the reader.
fn detached(body: &[u8], seq: u64) -> Vec<u8> {
    let mut h = b"R9US\x00\x00\x67\x45".to_vec();
    h.extend(seq.to_le_bytes());
    h.extend(root().domain.0);
    h.extend([0x46; 16]);
    h.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
    h.extend([0; 12]);
    h.extend(blake3_hash(body));
    h.extend(DalekEd25519.sign(&SEED, b"r9 mesh users sig\0", &h));
    h
}

#[test]
fn rejects_legacy_and_interim_directory_headers_and_labels() {
    const OLD_INTERIM_LABEL: &[u8] = b"r9 mesh users sig v2\0";
    const OLD_LEGACY_LABEL: &[u8] = b"r9 mesh users sig";
    let header = |byte4: u8, byte5: u8, label: &[u8]| -> Vec<u8> {
        let mut h = b"R9US".to_vec();
        h.extend([byte4, byte5, 0x67, 0x45]);
        h.extend(SEQ.to_le_bytes());
        h.extend(root().domain.0);
        h.extend([0x46; 16]);
        h.extend(u32::try_from(BODY.len()).unwrap().to_le_bytes());
        h.extend([0; 12]);
        h.extend(blake3_hash(BODY));
        h.extend(DalekEd25519.sign(&SEED, label, &h));
        h
    };
    let verify = |sig: Vec<u8>| VerifiedDirectory::verify(&sig, BODY, &root(), SEQ).map(|_| ());
    assert_eq!(verify(header(2, 0, OLD_INTERIM_LABEL)), Err(Error::Unsupported));
    assert_eq!(verify(header(1, 0, OLD_LEGACY_LABEL)), Err(Error::Unsupported));
    assert_eq!(verify(header(0, 1, b"r9 mesh users sig\0")), Err(Error::InvalidHeader));
    assert_eq!(verify(header(0, 0, OLD_INTERIM_LABEL)), Err(Error::Signature));
    assert_eq!(verify(header(0, 0, OLD_LEGACY_LABEL)), Err(Error::Signature));
    // Legacy 144-byte `R9US` v1 header under the old unversioned label.
    let mut legacy = b"R9US\x01\x00\x67\x45".to_vec();
    legacy.extend(SEQ.to_le_bytes());
    legacy.extend([0u8; 8]);
    legacy.extend(hash_auth_domain("users.test"));
    legacy.extend(u32::try_from(BODY.len()).unwrap().to_le_bytes());
    legacy.extend([0u8; 4]);
    legacy.extend(blake3_hash(BODY));
    legacy.extend(DalekEd25519.sign(&SEED, b"r9 mesh users sig", &legacy));
    assert_eq!(verify(legacy), Err(Error::Length));
}

#[test]
fn exact_detached_layout_and_distinct_full_width_labels() {
    let signature = directory::sign(&root(), SEQ, BODY, &SEED).unwrap();
    assert_eq!(signature.as_slice(), detached(BODY, SEQ));
    assert_eq!(&signature[..6], b"R9US\0\0");
    let users = VerifiedDirectory::verify(&signature, BODY, &root(), SEQ).unwrap();
    assert_eq!(users.sequence(), SEQ);
    assert_eq!(users.digest(), &blake3_hash(BODY));
    assert_eq!(users.root(), &root());
    for (id, name) in [(1, "alice"), ((1 << 53) + 1, "bob"), (u64::MAX, "last")] {
        assert_eq!(users.user_name(Uid::new(id).unwrap()), Some(name));
    }
    assert_eq!(users.user_name(Uid::new(2).unwrap()), None);
    assert_eq!(
        users.groups(),
        &[(Gid(0), "zero"), (Gid(1), "low"), (Gid(4294967297), "import"), (Gid(u64::MAX), "end")]
    );
}

#[test]
fn refuse_wrong_pin_legacy_stale_and_substituted_bytes() {
    let sig = detached(BODY, SEQ);
    let verify = |signature: &[u8], body: &[u8], pin: &RootPin, floor| {
        VerifiedDirectory::verify(signature, body, pin, floor).map(|_| ())
    };
    let mut pin = root();
    pin.key.issuer_id = IssuerId::new([0x99; 16]).unwrap();
    assert_eq!(verify(&sig, BODY, &pin, SEQ), Err(Error::IssuerMismatch));
    pin = root();
    pin.key.kid = KeyId::new(8).unwrap();
    assert_eq!(verify(&sig, BODY, &pin, SEQ), Err(Error::IssuerMismatch));
    pin = root();
    pin.domain = Domain::from_name("other.test");
    assert_eq!(verify(&sig, BODY, &pin, SEQ), Err(Error::DomainMismatch));
    pin = root();
    pin.key.ed25519_pub = DalekEd25519.pubkey_from_seed(&[9; 32]);
    assert_eq!(verify(&sig, BODY, &pin, SEQ), Err(Error::Signature));
    assert_eq!(directory::sign(&pin, SEQ, BODY, &SEED), Err(Error::IssuerMismatch));
    assert_eq!(verify(&sig, BODY, &root(), SEQ + 1), Err(Error::Stale));
    assert_eq!(verify(&detached(BODY, 0), BODY, &root(), 0), Err(Error::InvalidHeader));
    assert_eq!(directory::sign(&root(), 0, BODY, &SEED), Err(Error::InvalidHeader));
    let mut changed = BODY.to_vec();
    changed[1] = b'5';
    assert_eq!(verify(&sig, &changed, &root(), SEQ), Err(Error::BodyDigest));
    changed.push(b'\n');
    assert_eq!(verify(&sig, &changed, &root(), SEQ), Err(Error::Length));
    let mut v1 = b"R9US\x01\x00\x67\x45".to_vec();
    v1.extend(SEQ.to_le_bytes());
    v1.extend([0u8; 8]);
    v1.extend(hash_auth_domain("users.test"));
    v1.extend(u32::try_from(b"1:alice::\n".len()).unwrap().to_le_bytes());
    v1.extend([0u8; 4]);
    v1.extend(blake3_hash(b"1:alice::\n"));
    v1.extend(DalekEd25519.sign(&SEED, b"r9 mesh users sig", &v1));
    assert!(verify(&v1, b"1:alice::\n", &root(), SEQ).is_err());
    for offset in [0, 4, 5, 8, 48, 52, 63, 64, 96, 159] {
        let mut altered = sig.clone();
        altered[offset] ^= 1;
        assert!(verify(&altered, BODY, &root(), 0).is_err(), "byte {offset}");
    }
    assert!(verify(&sig[..159], BODY, &root(), 0).is_err());
    assert!(verify(&[sig, vec![0]].concat(), BODY, &root(), 0).is_err());
}

#[test]
fn even_signed_rows_require_canonical_ids_names_and_complete_references() {
    for body in [
        &b"0:a::"[..],
        b"01:a::",
        b"+1:a::",
        b"g:a::",
        b"g01:a::",
        b"g-1:a::",
        b"18446744073709551616:a::",
        b"g18446744073709551616:a::",
        b"1:a::\n1:b::",
        b"g0:x::\ng0:y::",
        b"1:x::\ng2:x::",
        b"1:none::",
        b"1:bad name::",
        b"1:\xff::",
        b"1:abcdefghijklmnopqrstuvwxyzAB::",
        b"1:a:",
        b"1:a:::",
        b"1:a::\n\n",
        b"1:a::\r\n",
        b"1:a:ghost:",
        b"1:a::ghost",
        b"1:a::a,",
        b"1:a:a,a:",
    ] {
        let sig = detached(body, 1);
        assert!(VerifiedDirectory::verify(&sig, body, &root(), 1).is_err(), "{body:?}");
        assert!(directory::sign(&root(), 1, body, &SEED).is_err(), "{body:?}");
    }
}

#[test]
fn bounds_apply_before_building_indexes_and_reverse_order_is_supported() {
    let mut rows = String::new();
    for id in (1..=MAX_ROWS).rev() {
        use std::fmt::Write;
        writeln!(rows, "{id}:x{id}::").unwrap();
    }
    let sig = detached(rows.as_bytes(), 1);
    let users = VerifiedDirectory::verify(&sig, rows.as_bytes(), &root(), 1).unwrap();
    assert_eq!(users.user_name(Uid::new(1).unwrap()), Some("x1"));
    rows.push_str("g0:extra::\n");
    for body in [rows.into_bytes(), vec![b'a'; MAX_LINE + 1], vec![b'a'; MAX_BODY + 1]] {
        assert_eq!(directory::sign(&root(), 1, &body, &SEED), Err(Error::Limit));
        assert!(matches!(
            VerifiedDirectory::verify(&detached(&body, 1), &body, &root(), 1),
            Err(Error::Limit)
        ));
    }
}
