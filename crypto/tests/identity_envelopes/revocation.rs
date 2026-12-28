use super::{CRL_LABEL, DOMAIN, ISSUER, TEST_SEED, domain_crl, idset64};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::crl::{Advance, EPOCH_SECS, Freshness, MAX_CRL_AGE_EPOCHS, Stale};
use crypto::identity::{CrlError as Error, *};
use crypto::mac::blake3_hash;
use ds::idset64::{Error as SetError, IdSet64};

const NOW: u64 = 1_800_000_000;
const FIELDS: CrlFields = CrlFields { seq: 9, min_valid_epoch: 1, current_epoch: 5 };
const WIDE: u64 = (1 << 32) + 42;
const B: [u8; 16] = [0x22; 16];
const NEXT_SEED: [u8; 32] = [0x73; 32];

fn issuer(bytes: [u8; 16]) -> IssuerId {
    IssuerId::new(bytes).unwrap()
}

fn key(id: [u8; 16], kid: u16, seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: issuer(id),
        kid: KeyId::new(kid).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn root() -> RootPin {
    RootPin { domain: Domain::from_name(DOMAIN), key: key(ISSUER, 7, &TEST_SEED) }
}

fn reference(id: [u8; 16], serial: u64) -> CertificateRef {
    CertificateRef {
        domain: root().domain,
        issuer_id: issuer(id),
        serial: Serial::new(serial).unwrap(),
    }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn sign(fields: CrlFields, uids: &[u64], entries: &[(IssuerId, &IdSet64)]) -> Vec<u8> {
    fields.sign(&root(), &set(uids), entries, &TEST_SEED).unwrap()
}

fn verify(bytes: &[u8]) -> VerifiedCrl {
    VerifiedCrl::verify(bytes, &root(), NOW).unwrap()
}

fn state(bytes: &[u8]) -> CrlState {
    let mut state = CrlState::default();
    assert_eq!(state.publish(verify(bytes), NOW), Ok(Advance::Newer));
    state
}

#[test]
fn exact_signed_crl_vector() {
    let vectors = idset64::vectors();
    let frame = |name: &str| &vectors.iter().find(|v| v.name == name).unwrap().wire;
    let bytes = domain_crl(frame("empty"), frame("max"));
    let max = set(&[u64::MAX]);
    assert_eq!(sign(FIELDS, &[], &[(issuer(ISSUER), &max), (issuer(B), &max)]), bytes);
    let state = state(&bytes);
    let view = state.fresh(NOW).unwrap();
    assert_eq!(view.fields(), FIELDS);
    assert_eq!(view.domain(), root().domain);
    for id in [ISSUER, B] {
        assert!(view.is_certificate_revoked(reference(id, u64::MAX)));
        assert!(!view.is_certificate_revoked(reference(id, u64::from(u32::MAX))));
    }
    assert!(!view.is_user_revoked(root().domain, Uid::new(u64::MAX).unwrap()));
}

#[test]
fn serials_stay_issuer_local_across_rotation_and_restart() {
    let serials = set(&[42, u64::from(u32::MAX), 1 << 32, u64::MAX]);
    let entries = [(issuer(ISSUER), &serials)];
    let bytes = sign(FIELDS, &[WIDE], &entries);
    let mut state = CrlState::restore(verify(&bytes));
    let next = RootPin { key: key(ISSUER, 8, &NEXT_SEED), ..root() };
    let updated = CrlFields { seq: 10, ..FIELDS };
    for (pin, fields, expected) in [
        (RootPin { domain: Domain([3; 16]), ..next }, updated, Error::DomainMismatch),
        (RootPin { key: key(B, 8, &NEXT_SEED), ..next }, updated, Error::IssuerMismatch),
        (RootPin { key: key(ISSUER, 7, &NEXT_SEED), ..next }, updated, Error::IssuerMismatch),
        (next, FIELDS, Error::SequenceConflict),
    ] {
        let wire = fields.sign(&pin, &set(&[WIDE]), &entries, &NEXT_SEED).unwrap();
        let candidate = VerifiedCrl::verify(&wire, &pin, NOW).unwrap();
        assert_eq!(state.publish(candidate, NOW), Err(expected));
        assert_eq!(state.fresh(NOW).unwrap().fields(), FIELDS);
    }
    let rotated = updated.sign(&next, &set(&[WIDE]), &entries, &NEXT_SEED).unwrap();
    assert_eq!(VerifiedCrl::verify(&rotated, &root(), NOW).err(), Some(Error::IssuerMismatch));
    state.publish(VerifiedCrl::verify(&rotated, &next, NOW).unwrap(), NOW).unwrap();
    let view = state.fresh(NOW).unwrap();
    for serial in serials.iter() {
        assert!(view.is_certificate_revoked(reference(ISSUER, serial)));
        assert!(!view.is_certificate_revoked(reference(B, serial)));
    }
    let other = Domain::from_name("other.test");
    assert!(
        !view.is_certificate_revoked(CertificateRef { domain: other, ..reference(ISSUER, 42) })
    );
    assert!(!view.is_certificate_revoked(reference(ISSUER, WIDE)));
    let uid = Uid::new(WIDE).unwrap();
    assert!(view.is_user_revoked(root().domain, uid));
    assert!(!view.is_user_revoked(other, uid));
    assert!(!view.is_user_revoked(root().domain, Uid::new(42).unwrap()));
}

#[test]
fn credentials_check_parent_leaf_user_and_valid_from_against_fresh_state() {
    let sub = key(B, 2, &NEXT_SEED);
    let uid = Uid::new(u64::MAX).unwrap();
    let leaf = CertificateFields {
        reference: reference(B, WIDE),
        issuer_kid: sub.kid,
        valid_from: 2,
        expires: 100,
        static_x25519_pub: [9; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&NEXT_SEED),
        subject: Subject::User(uid),
    };
    let parent = CertificateFields {
        reference: reference(ISSUER, WIDE),
        issuer_kid: root().key.kid,
        subject: Subject::Authority(sub),
        static_x25519_pub: [10; 32],
        beacon_signing_pub: [0; 32],
        ..leaf
    };
    let parsed = ParsedCredential::new(
        BundledCertificate::sign(leaf, &set(&[]), &NEXT_SEED).unwrap(),
        Some(BundledCertificate::sign(parent, &set(&[]), &TEST_SEED).unwrap()),
    )
    .unwrap();
    let check = |wire: Vec<u8>| {
        let state = state(&wire);
        let view = state.fresh(NOW).unwrap();
        parsed.verify(&root(), &leaf.static_x25519_pub, view.fields().current_epoch, &view).err()
    };
    for cert in [parent, leaf] {
        let bytes = sign(FIELDS, &[], &[(cert.reference.issuer_id, &set(&[WIDE]))]);
        assert_eq!(check(bytes), Some(CredentialError::RevokedCertificate(cert.reference)));
    }
    assert_eq!(
        check(sign(FIELDS, &[uid.get()], &[])),
        Some(CredentialError::RevokedUser(root().domain, uid))
    );
    assert_eq!(
        check(sign(CrlFields { min_valid_epoch: 3, ..FIELDS }, &[], &[])),
        Some(CredentialError::BelowEpochFloor)
    );
    assert_eq!(check(sign(CrlFields { min_valid_epoch: 2, ..FIELDS }, &[], &[])), None);
}

#[test]
fn pinned_root_only_and_every_region_authenticated() {
    let pin = root();
    let bytes = sign(FIELDS, &[42], &[(issuer(B), &set(&[WIDE]))]);
    assert_eq!(FIELDS.sign(&pin, &set(&[]), &[], &NEXT_SEED), Err(Error::IssuerMismatch));
    for (bad_pin, expected) in [
        (RootPin { domain: Domain([7; 16]), ..pin }, Error::DomainMismatch),
        (RootPin { key: key(B, 7, &TEST_SEED), ..pin }, Error::IssuerMismatch),
        (RootPin { key: key(ISSUER, 8, &TEST_SEED), ..pin }, Error::IssuerMismatch),
        (RootPin { key: key(ISSUER, 7, &NEXT_SEED), ..pin }, Error::Signature),
    ] {
        assert_eq!(VerifiedCrl::verify(&bytes, &bad_pin, NOW).err(), Some(expected));
    }
    for at in [
        0,
        7,
        8,
        12,
        14,
        16,
        32,
        48,
        56,
        58,
        60,
        64,
        68,
        79,
        80,
        111,
        112,
        175,
        225,
        226,
        bytes.len() - 1,
    ] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        assert!(VerifiedCrl::verify(&bad, &pin, NOW).is_err(), "{at}");
    }
    for end in 0..bytes.len() {
        assert!(VerifiedCrl::verify(&bytes[..end], &pin, NOW).is_err());
    }
}

fn resign_with(bytes: &mut [u8], label: &[u8]) {
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    let hash = blake3_hash(&bytes[176..]);
    bytes[80..112].copy_from_slice(&hash);
    let signature = DalekEd25519.sign(&TEST_SEED, label, &bytes[..112]);
    bytes[112..176].copy_from_slice(&signature);
}

fn resign(bytes: &mut [u8]) {
    resign_with(bytes, CRL_LABEL);
}

#[test]
fn old_crl_magic_and_label_are_rejected() {
    let wire = sign(FIELDS, &[1], &[(issuer(B), &set(&[WIDE]))]);
    let mut old_magic = wire.clone();
    old_magic[..8].copy_from_slice(b"R9CRL002");
    assert_eq!(VerifiedCrl::verify(&old_magic, &root(), NOW).err(), Some(Error::Unsupported));
    let header: [u8; CRL_HEADER_LEN] = old_magic[..176].try_into().unwrap();
    assert_eq!(crl_total_len(&header), Err(Error::Unsupported));
    let mut old_label = wire;
    resign_with(&mut old_label, b"r9 mesh crl v2\0");
    assert_eq!(VerifiedCrl::verify(&old_label, &root(), NOW).err(), Some(Error::Signature));
}

#[test]
fn signed_malformed_lists_never_become_clean() {
    let singleton = set(&[1]);
    let a = (issuer(ISSUER), &singleton);
    let b = (issuer(B), &singleton);
    for entries in [[a, a], [b, a], [a, (issuer(B), &set(&[]))]] {
        assert_eq!(
            FIELDS.sign(&root(), &singleton, &entries, &TEST_SEED),
            Err(Error::InvalidDirectory)
        );
    }
    let zero = set(&[0]);
    assert_eq!(FIELDS.sign(&root(), &zero, &[], &TEST_SEED), Err(Error::InvalidField));
    assert_eq!(
        FIELDS.sign(&root(), &singleton, &[(issuer(B), &zero)], &TEST_SEED),
        Err(Error::InvalidField)
    );
    let wire = sign(FIELDS, &[1], &[a, b]);
    let mut legacy = wire.clone();
    legacy[..8].copy_from_slice(b"R9CR\x01\0\x07\0");
    assert_eq!(VerifiedCrl::verify(&legacy, &root(), NOW).err(), Some(Error::Unsupported));
    let first = 176 + 50;
    let second = first + 16 + 50;
    let reject = |mut bytes: Vec<u8>| {
        resign(&mut bytes);
        assert!(VerifiedCrl::verify(&bytes, &root(), NOW).is_err());
    };
    for (at, value) in [
        (14, 1),
        (79, 1),
        (48, 0),
        (58, 0),
        (56, 6),
        (60, 1),
        (64, 49),
        (64, 51),
        (176 + 48, 0),
        (second + 16 + 48, 0),
        (second + 16, 0),
    ] {
        let mut bytes = wire.clone();
        bytes[at] = value;
        reject(bytes);
    }
    for id in [[0; 16], ISSUER, [1; 16]] {
        let mut bytes = wire.clone();
        bytes[second..second + 16].copy_from_slice(&id);
        reject(bytes);
    }
    for len in [0u64, 32, 49, 51, u64::MAX] {
        let mut bytes = wire.clone();
        bytes[first + 24..first + 32].copy_from_slice(&len.to_le_bytes());
        reject(bytes);
    }
    reject(wire[..wire.len() - 1].to_vec());
    reject([wire.as_slice(), &[0]].concat());
    let vectors = idset64::vectors();
    let frame = |name: &str| &vectors.iter().find(|v| v.name == name).unwrap().wire;
    let empty = frame("empty");
    let mut empty_last = domain_crl(empty, frame("boundaries"));
    empty_last.truncate(empty_last.len() - frame("boundaries").len());
    empty_last.extend(empty);
    resign(&mut empty_last);
    assert_eq!(VerifiedCrl::verify(&empty_last, &root(), NOW).err(), Some(Error::InvalidDirectory));
    let mut noncanonical = frame("array-run").clone();
    noncanonical[42] = 1;
    noncanonical[48..].copy_from_slice(&[7, 0, 1, 0]);
    for bytes in [domain_crl(empty, &noncanonical), domain_crl(&noncanonical, frame("max"))] {
        assert_eq!(
            VerifiedCrl::verify(&bytes, &root(), NOW).err(),
            Some(Error::Set(SetError::Invalid))
        );
    }
}

#[test]
fn publication_preserves_history_and_only_refreshes_identical_bytes() {
    let expires = NOW + MAX_CRL_AGE_EPOCHS * EPOCH_SECS;
    let mut state = CrlState::default();
    assert_eq!(state.fresh(NOW).err(), Some(Error::Freshness(Freshness::Stale(Stale::NoCrl))));
    let bytes = sign(FIELDS, &[WIDE], &[]);
    let future = VerifiedCrl::verify(&bytes, &root(), NOW + EPOCH_SECS + 1).unwrap();
    assert_eq!(
        state.publish(future, NOW),
        Err(Error::Freshness(Freshness::Stale(Stale::FutureDated)))
    );
    state.publish(verify(&bytes), NOW).unwrap();
    assert!(state.fresh(expires).is_ok());
    let later = expires + 1;
    assert!(state.fresh(later).is_err());
    for (fields, expected) in [
        (CrlFields { seq: 8, ..FIELDS }, Error::SequenceRollback),
        (FIELDS, Error::SequenceConflict),
        (CrlFields { current_epoch: 6, ..FIELDS }, Error::SequenceConflict),
        (CrlFields { seq: 10, min_valid_epoch: 0, ..FIELDS }, Error::FloorRollback),
        (
            CrlFields { seq: 10, current_epoch: 4, ..FIELDS },
            Error::Freshness(Freshness::Rollback { epoch: 4, newest: 5 }),
        ),
    ] {
        let wire = sign(fields, &[], &[]);
        let candidate = VerifiedCrl::verify(&wire, &root(), later).unwrap();
        assert_eq!(state.publish(candidate, later), Err(expected));
        assert!(state.fresh(later).is_err());
    }
    let newer = sign(CrlFields { seq: u64::MAX, ..FIELDS }, &[], &[]);
    assert!(matches!(
        state.publish(verify(&newer), later),
        Err(Error::Freshness(Freshness::Stale(Stale::TooOld { .. })))
    ));
    let refreshed = VerifiedCrl::verify(&bytes, &root(), later).unwrap();
    assert_eq!(state.publish(refreshed, later), Ok(Advance::Same));
    assert!(state.fresh(later).unwrap().is_user_revoked(root().domain, Uid::new(WIDE).unwrap()));
    let next = VerifiedCrl::verify(&newer, &root(), later).unwrap();
    assert_eq!(state.publish(next, later), Ok(Advance::Newer));
    assert_eq!(state.publish(verify(&bytes), later), Err(Error::SequenceRollback));
    assert_eq!(state.fresh(later).unwrap().fields().seq, u64::MAX);
}

#[test]
fn header_bounds_and_directory_limit_precede_body_allocation() {
    assert_eq!(MAX_CRL_LEN, 16_842_928);
    let one = set(&[42]);
    let mut entries: Vec<_> = (1u128..=4096).map(|i| (issuer(i.to_be_bytes()), &one)).collect();
    let bytes = sign(FIELDS, &[], &entries);
    let state = state(&bytes);
    assert!(
        state.fresh(NOW).unwrap().is_certificate_revoked(reference(4096u128.to_be_bytes(), 42))
    );
    entries.push((issuer(4097u128.to_be_bytes()), &one));
    assert_eq!(FIELDS.sign(&root(), &one, &entries, &TEST_SEED), Err(Error::Limit));
    let mut h: [u8; CRL_HEADER_LEN] = bytes[..176].try_into().unwrap();
    h[8..12].copy_from_slice(&(MAX_CRL_LEN as u32).to_le_bytes());
    assert_eq!(crl_total_len(&h), Ok(MAX_CRL_LEN));
    for (at, value) in [(8, MAX_CRL_LEN + 1), (60, 4097), (60, 4095), (64, CRL_LIMITS.bytes + 1)] {
        let mut bad = h;
        bad[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        assert_eq!(crl_total_len(&bad), Err(Error::Limit));
    }
}

// A dense run per container; never materialize billions of IDs.
fn dense(containers: u16) -> Vec<u8> {
    let mut bytes = b"R9IDSET\0".to_vec();
    bytes.extend((40 + 12 * u64::from(containers)).to_le_bytes());
    bytes.extend(1u64.to_le_bytes());
    bytes.extend((u64::from(containers) << 16).to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(u32::from(containers).to_le_bytes());
    for i in 0..containers {
        bytes.extend(i.to_le_bytes());
        bytes.extend([1, 0, 255, 255, 4, 0, 0, 0, 255, 255]);
    }
    bytes
}

#[test]
fn aggregate_budget_spans_uid_and_all_serial_frames() {
    let uid_frame = dense(32768);
    let serial_frame = dense(16384);
    let exact = domain_crl(&uid_frame, &serial_frame);
    let state = state(&exact);
    let view = state.fresh(NOW).unwrap();
    assert!(view.is_user_revoked(root().domain, Uid::new(1 << 32).unwrap()));
    assert!(view.is_certificate_revoked(reference(B, (1 << 32) + (1 << 30) - 1)));
    assert!(!view.is_certificate_revoked(reference(B, (1 << 32) + (1 << 30))));
    let serials = IdSet64::decode_exact(&serial_frame, CRL_LIMITS).unwrap();
    let entries = [(issuer(ISSUER), &serials), (issuer(B), &serials)];
    let mut uids = IdSet64::decode_exact(&uid_frame, CRL_LIMITS).unwrap();
    assert_eq!(FIELDS.sign(&root(), &uids, &entries, &TEST_SEED).unwrap(), exact);
    uids.insert(u64::MAX);
    let mut excess = vec![0; uids.encoded_len().unwrap()];
    uids.encode_into(&mut excess).unwrap();
    let bytes = domain_crl(&excess, &serial_frame);
    assert_eq!(VerifiedCrl::verify(&bytes, &root(), NOW).err(), Some(Error::Set(SetError::Limit)));
    assert_eq!(FIELDS.sign(&root(), &uids, &entries, &TEST_SEED), Err(Error::Set(SetError::Limit)));
}
