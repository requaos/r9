use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::*;
use crypto::mac::blake3_hash;
use ds::idset64::IdSet64;
use r9term_proto::enrollment::*;

const DOMAIN: &str = "vectors.test";
const GATEWAY: &str = "tcp!edge.test!17010";
const ENDPOINT: &str = "tcp!enroll.test!17011";
const ROOT: [u8; 32] = [0x42; 32];
const SUB: [u8; 32] = [0x53; 32];
const WIDE: u64 = (1 << 32) + 42;
const UID: u64 = (1 << 53) + 1;

fn key(id: u8, seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([id; 16]).unwrap(),
        kid: KeyId::new(7).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn root() -> RootPin {
    RootPin { domain: Domain::from_name(DOMAIN), key: key(0x11, &ROOT) }
}

const fn peer(first: u8) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[0] = first;
    bytes
}

fn sign(
    subject: Subject,
    serial: u64,
    groups: &IdSet64,
    issuer: AuthorityKey,
    seed: &[u8; 32],
) -> BundledCertificate {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: root().domain,
            issuer_id: issuer.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: issuer.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: match subject {
            Subject::User(_) => peer(9),
            Subject::Node => peer(10),
            Subject::Authority(_) => peer(11),
        },
        beacon_signing_pub: match subject {
            Subject::Authority(_) => [0; 32],
            _ => DalekEd25519.pubkey_from_seed(&[0x66; 32]),
        },
        subject,
    };
    BundledCertificate::sign(fields, groups, seed).unwrap()
}

fn user(uid: u64) -> Subject {
    Subject::User(Uid::new(uid).unwrap())
}

fn direct(subject: Subject, serial: u64, groups: &IdSet64) -> ParsedCredential {
    ParsedCredential::new(sign(subject, serial, groups, root().key, &ROOT), None).unwrap()
}

fn delegated(
    subject: Subject,
    serial: u64,
    groups: &IdSet64,
    ceiling: &IdSet64,
) -> ParsedCredential {
    let sub = key(0x22, &SUB);
    let parent = sign(Subject::Authority(sub), WIDE, ceiling, root().key, &ROOT);
    ParsedCredential::new(sign(subject, serial, groups, sub, &SUB), Some(parent)).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn crl(uids: &[u64], revoked: &[(IssuerId, &IdSet64)]) -> CrlState {
    let fields = CrlFields { seq: 9, min_valid_epoch: 1, current_epoch: 5 };
    let bytes = fields.sign(&root(), &set(uids), revoked, &ROOT).unwrap();
    let mut state = CrlState::default();
    state.publish(VerifiedCrl::verify(&bytes, &root(), 1000).unwrap(), 1000).unwrap();
    state
}

fn trust<'a>(pin: &'a RootPin, crl: &'a CrlState) -> EnrollmentTrust<'a> {
    const USER_KEY: [u8; 32] = peer(9);
    EnrollmentTrust { pin, crl, now_unix: 1001, epoch_floor: 1, user_x25519_pub: &USER_KEY }
}

fn minimal() -> Vec<u8> {
    let empty = IdSet64::new();
    let user = direct(user(1001), 1, &empty);
    let gateway = direct(Subject::Node, 2, &empty);
    encode_bundle(&root(), 5, 0, &user, &gateway, None).unwrap()
}

fn offline(bundle: &ParsedBundle<'_>) -> EnrollmentQr {
    EnrollmentQr::offline(root(), DOMAIN, GATEWAY, bundle).unwrap()
}

fn ticket() -> EnrollmentQr {
    EnrollmentQr::online(root(), DOMAIN, GATEWAY, peer(10), [0xaf; 32], ENDPOINT).unwrap()
}

fn hash(bytes: &[u8]) -> String {
    blake3_hash(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn matches_is0_offline_file_and_qr() {
    let bytes = minimal();
    assert_eq!(bytes.len(), 704);
    assert_eq!(hash(&bytes), "0cce741fdb35a459a56a9f9ac6a3bc52470114159a8a4489bff84f752f58f764");
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = offline(&bundle);
    let raw = qr.to_bytes();
    assert_eq!(hash(&raw), "75eea89c7834f8d2ef80cbec69d8a458f23c42ba51586624feda64a4ec8ac145");
    let uri = qr.to_uri();
    assert_eq!(uri.len(), 178);
    let scan = EnrollmentQr::from_uri(&uri).unwrap();
    assert_eq!(scan.to_bytes(), raw);
    assert_eq!(scan.sas_digits(), compute_six_digit_sas(&raw));
    assert_eq!(scan.domain(), DOMAIN);
    assert_eq!(scan.gateway(), GATEWAY);
    assert_eq!(scan.anchor(), &root());
    let verified = bundle.verify_offline(&scan, &trust(&root(), &crl(&[], &[]))).unwrap();
    assert!(std::ptr::eq(verified.as_bytes(), bytes.as_slice()));
    assert!(verified.wrapped_psk().is_none());
    assert_eq!(verified.pop_ttl_secs(), 0);
    assert!(verified.user().granted_groups().is_empty());
    assert!(verified.gateway().granted_groups().is_empty());
}

#[test]
fn online_wire_binds_gateway_and_preserves_full_ids_and_grants() {
    let groups = set(&[0, 63, 64, 8192, 0x1_0000_0001]);
    let person = direct(user(UID), WIDE, &groups);
    let gateway = direct(Subject::Node, u64::MAX, &IdSet64::new());
    let wrapped = WrappedPsk([0xab; 32]);
    let bytes = encode_bundle(&root(), 5, 120, &person, &gateway, Some(wrapped)).unwrap();
    assert_eq!(
        hash(&bytes[96..442]),
        "4669b0c0fb5b0c0d81321d0ed8880507f97017908391a84f525cc959d272dcdb"
    );
    assert_eq!(&bytes[12..14], &[1, 0]);
    assert_eq!(&bytes[746..], &wrapped.0);
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let mut expected = b"R9QR\0\x01\x07\0".to_vec();
    expected.extend([0x11; 16]);
    expected.extend(root().key.ed25519_pub);
    expected.extend(b"\x0cvectors.test");
    expected.extend(gateway.leaf().fields.node_id().0);
    expected.extend(peer(10));
    expected.extend([0xaf; 32]);
    expected.extend(b"\x13tcp!edge.test!17010\x15tcp!enroll.test!17011");
    let scan = EnrollmentQr::from_uri(&ticket().to_uri()).unwrap();
    assert_eq!(*scan.to_bytes(), expected);
    let QrKind::OnlineTicket { one_time_token, enroll_endpoint, .. } = scan.kind() else {
        panic!()
    };
    assert_eq!(**one_time_token, [0xaf; 32]);
    assert_eq!(enroll_endpoint, ENDPOINT);
    let pin = root();
    let state = crl(&[1], &[(pin.key.issuer_id, &set(&[42]))]);
    let trust = trust(&pin, &state);
    let verified = bundle.verify_online(&scan, &trust).unwrap();
    assert_eq!(verified.credential_bytes(), (&bytes[96..442], &bytes[442..746]));
    assert!(verified.wrapped_psk() == Some(wrapped));
    assert_eq!(verified.pop_ttl_secs(), 120);
    assert_eq!(verified.user().principal(), Principal::User(pin.domain, Uid::new(UID).unwrap()));
    assert_eq!(verified.user().leaf().fields.reference.serial.get(), WIDE);
    assert_eq!(verified.gateway().leaf().fields.reference.serial.get(), u64::MAX);
    for gid in [0, 63, 64, 0x1_0000_0001] {
        assert!(verified.user().grants_group(pin.domain, Gid(gid)));
    }
    assert!(!verified.user().grants_group(pin.domain, Gid(1)));
    let other = EnrollmentQr::online(pin, DOMAIN, GATEWAY, peer(11), [1; 32], ENDPOINT).unwrap();
    assert_eq!(
        bundle.verify_online(&other, &trust).err(),
        Some(Error::Credential(CredentialError::KeyBinding))
    );
    assert_eq!(bundle.verify_offline(&scan, &trust).err(), Some(Error::WrongKind));
    assert_eq!(bundle.verify_online(&offline(&bundle), &trust).err(), Some(Error::WrongKind));
    expected[69] ^= 1;
    assert_eq!(EnrollmentQr::from_bytes(&expected).err(), Some(Error::GatewayMismatch));
}

#[test]
fn exact_file_length_digest_and_anchor_are_independent_checks() {
    let mut bytes = minimal();
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = offline(&bundle);
    let pin = root();
    let state = crl(&[], &[]);
    let trusted = trust(&pin, &state);
    assert_eq!(qr.check_file_commitment(&bytes[..703]), Err(Error::Length));
    for offset in [6, 8, 24, 55, 57] {
        let mut raw = qr.to_bytes();
        raw[offset] ^= 1;
        let changed = EnrollmentQr::from_bytes(&raw).unwrap();
        changed.check_file_commitment(&bytes).unwrap();
        assert_eq!(bundle.verify_offline(&changed, &trusted).err(), Some(Error::AnchorMismatch));
        assert_eq!(
            bundle.verify_offline(&changed, &trust(changed.anchor(), &state)).err(),
            Some(Error::AnchorMismatch)
        );
        assert_eq!(
            bundle.verify_offline(&qr, &trust(changed.anchor(), &state)).err(),
            Some(Error::AnchorMismatch)
        );
    }
    let mut raw = qr.to_bytes();
    raw[89] ^= 1;
    let changed = EnrollmentQr::from_bytes(&raw).unwrap();
    assert_eq!(bundle.verify_offline(&changed, &trusted).err(), Some(Error::Length));
    let mut raw = qr.to_bytes();
    *raw.last_mut().unwrap() ^= 1;
    let changed = EnrollmentQr::from_bytes(&raw).unwrap();
    assert_eq!(bundle.verify_offline(&changed, &trusted).err(), Some(Error::FileDigest));
    bundle.verify_offline(&qr, &trusted).unwrap();
    bytes[18] ^= 1;
    let retry = ParsedBundle::from_bytes(&bytes).unwrap();
    assert_eq!(retry.verify_offline(&qr, &trusted).err(), Some(Error::FileDigest));
    bytes[64] ^= 1;
    let changed = ParsedBundle::from_bytes(&bytes).unwrap();
    assert_eq!(changed.verify_online(&ticket(), &trusted).err(), Some(Error::AnchorMismatch));
}

#[test]
fn matching_digest_is_not_authentication_of_either_chain() {
    let mut bytes = minimal();
    let state = crl(&[], &[]);
    for at in [96 + 16 + 192, 400 + 16 + 192] {
        bytes[at] ^= 1;
        let parsed = ParsedBundle::from_bytes(&bytes).unwrap();
        let qr = offline(&parsed);
        qr.check_file_commitment(&bytes).unwrap();
        assert_eq!(
            parsed.verify_offline(&qr, &trust(&root(), &state)).err(),
            Some(Error::Credential(CredentialError::Signature))
        );
        bytes[at] ^= 1;
    }
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = offline(&bundle);
    let pin = root();
    let mut trusted = trust(&pin, &state);
    trusted.user_x25519_pub = &[1; 32];
    assert_eq!(
        bundle.verify_offline(&qr, &trusted).err(),
        Some(Error::Credential(CredentialError::KeyBinding))
    );
    let mut trusted = trust(&pin, &state);
    trusted.now_unix += 3 * 86_400;
    assert!(matches!(
        bundle.verify_offline(&qr, &trusted),
        Err(Error::Crl(CrlError::Freshness(_)))
    ));
    assert!(matches!(
        bundle.verify_offline(&qr, &trust(&pin, &CrlState::default())),
        Err(Error::Crl(CrlError::Freshness(_)))
    ));
    let mut trusted = trust(&pin, &state);
    trusted.epoch_floor = 101;
    assert_eq!(
        bundle.verify_offline(&qr, &trusted).err(),
        Some(Error::Credential(CredentialError::OutsideValidity))
    );
    bytes[16] = 6;
    let future = ParsedBundle::from_bytes(&bytes).unwrap();
    assert_eq!(
        future.verify_online(&ticket(), &trust(&pin, &state)).err(),
        Some(Error::FutureEpoch)
    );
}

#[test]
fn delegated_chains_obey_ceilings_and_issuer_scoped_revocations() {
    let pin = root();
    let groups = set(&[0, 63, 64, WIDE, u64::MAX]);
    let person = delegated(user(u64::MAX), WIDE, &groups, &groups);
    let gateway = delegated(Subject::Node, WIDE + 1, &groups, &groups);
    let bytes = encode_bundle(&pin, 4, 0, &person, &gateway, None).unwrap();
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = offline(&bundle);
    let verified = bundle.verify_offline(&qr, &trust(&pin, &crl(&[], &[]))).unwrap();
    assert_eq!(verified.verified_at_epoch(), 5);
    assert!(verified.user().grants_group(pin.domain, Gid(u64::MAX)));
    let parent = verified.user().authority().unwrap().fields.reference;
    let leaf = verified.user().leaf().fields.reference;
    assert_eq!(parent.serial, leaf.serial);
    assert_ne!(parent.issuer_id, leaf.issuer_id);
    for reference in [parent, leaf, verified.gateway().leaf().fields.reference] {
        let state = crl(&[], &[(reference.issuer_id, &set(&[reference.serial.get()]))]);
        assert_eq!(
            bundle.verify_offline(&qr, &trust(&pin, &state)).err(),
            Some(Error::Credential(CredentialError::RevokedCertificate(reference)))
        );
    }
    let state = crl(&[u64::MAX], &[]);
    assert_eq!(
        bundle.verify_offline(&qr, &trust(&pin, &state)).err(),
        Some(Error::Credential(CredentialError::RevokedUser(
            pin.domain,
            Uid::new(u64::MAX).unwrap()
        )))
    );
    let excess = delegated(Subject::Node, WIDE + 1, &groups, &set(&[42]));
    let bytes = encode_bundle(&pin, 5, 0, &person, &excess, None).unwrap();
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    assert_eq!(
        bundle.verify_online(&ticket(), &trust(&pin, &crl(&[], &[]))).err(),
        Some(Error::Credential(CredentialError::GroupEscalation))
    );
}

#[test]
fn header_preflight_bounds_every_component_and_refuses_v1_or_extra_data() {
    let bytes = minimal();
    let header: &[u8; HEADER_LEN] = bytes.first_chunk().unwrap();
    assert_eq!(bundle_total_len(header), Ok(704));
    for end in 0..bytes.len() {
        assert!(ParsedBundle::from_bytes(&bytes[..end]).is_err(), "{end}");
    }
    for at in [0, 7, 8, 12, 13, 20, 24, 28, 31, 32, 48, 96, 399, 400, 703] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        assert!(ParsedBundle::from_bytes(&bad).is_err(), "{at}");
    }
    for range in [14..16, 16..18, 48..64, 64..96] {
        let mut bad = *header;
        bad[range].fill(0);
        assert!(bundle_total_len(&bad).is_err());
    }
    for at in [8, 20, 24] {
        let mut bad = *header;
        bad[at..at + 4].fill(0xff);
        assert_eq!(bundle_total_len(&bad), Err(Error::Limit));
    }
    let mut extra = bytes.clone();
    extra.extend([0; 32]);
    assert!(ParsedBundle::from_bytes(&extra).is_err());
    extra[8..12].copy_from_slice(&736u32.to_le_bytes());
    assert!(ParsedBundle::from_bytes(&extra).is_err());
    let mut bad = bytes.clone();
    bad[96..].rotate_left(304);
    assert_eq!(ParsedBundle::from_bytes(&bad).err(), Some(Error::WrongRole));
    bad[..5].copy_from_slice(b"R9EB1");
    assert_eq!(ParsedBundle::from_bytes(&bad).err(), Some(Error::Unsupported));
}

#[test]
fn maximum_delegated_file_includes_all_four_sets_and_wrapped_tail() {
    let groups = set(&(0..7 * 65536 + 8088).step_by(2).collect::<Vec<_>>());
    let person = delegated(user(UID), WIDE, &groups, &groups);
    let gateway = delegated(Subject::Node, WIDE + 1, &groups, &groups);
    let mut bytes =
        encode_bundle(&root(), 5, 0, &person, &gateway, Some(WrappedPsk([0xda; 32]))).unwrap();
    assert_eq!(bytes.len(), 263_328);
    assert_eq!(bundle_total_len(bytes.first_chunk().unwrap()), Ok(MAX_BUNDLE_LEN));
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = offline(&bundle);
    let verified = bundle.verify_offline(&qr, &trust(&root(), &crl(&[], &[]))).unwrap();
    assert_eq!(verified.gateway().granted_groups().len(), groups.len());
    assert_eq!(verified.user().granted_groups().len(), groups.len());
    *bytes.last_mut().unwrap() ^= 1;
    assert_eq!(qr.check_file_commitment(&bytes), Err(Error::FileDigest));
    bytes[20..24].copy_from_slice(&131_601u32.to_le_bytes());
    bytes[24..28].copy_from_slice(&131_599u32.to_le_bytes());
    assert_eq!(bundle_total_len(bytes.first_chunk().unwrap()), Err(Error::Limit));
}

#[test]
fn qr_budget_is_combined_and_text_lengths_count_utf8_bytes() {
    let bytes = minimal();
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let domain = "é".repeat(100);
    let pin = RootPin { domain: Domain::from_name(&domain), ..root() };
    let online = |n| EnrollmentQr::online(pin, &domain, &"g".repeat(n), peer(10), [1; 32], "e");
    let max = online(151).unwrap();
    assert_eq!(max.to_bytes().len(), MAX_QR_LEN);
    assert_eq!(max.to_uri().len(), MAX_URI_LEN);
    assert_eq!(EnrollmentQr::from_uri(&max.to_uri()).unwrap().domain(), domain);
    assert_eq!(online(152).err(), Some(Error::Limit));
    assert_eq!(
        EnrollmentQr::from_uri(&format!("{}A", max.to_uri().as_str())).err(),
        Some(Error::Limit)
    );
    assert_eq!(EnrollmentQr::from_bytes(&vec![0; MAX_QR_LEN + 1]).err(), Some(Error::Limit));
    assert_eq!(online(0).err(), Some(Error::Length));
    assert_eq!(online(256).err(), Some(Error::Length));
    assert_eq!(
        EnrollmentQr::offline(root(), "other.test", GATEWAY, &bundle).err(),
        Some(Error::AnchorMismatch)
    );
    let mut raw = offline(&bundle).to_bytes();
    for n in [703u32, 263_329, u32::MAX] {
        raw[89..93].copy_from_slice(&n.to_le_bytes());
        assert_eq!(EnrollmentQr::from_bytes(&raw).err(), Some(Error::Length));
    }
}

#[test]
fn qr_rejects_truncation_trailing_bytes_bad_base64_and_legacy_formats() {
    let bytes = minimal();
    for qr in [ticket(), offline(&ParsedBundle::from_bytes(&bytes).unwrap())] {
        let mut raw = qr.to_bytes();
        for end in 0..raw.len() {
            assert!(EnrollmentQr::from_bytes(&raw[..end]).is_err(), "{end}");
        }
        for range in [6..8, 8..24, 24..56] {
            let mut bad = raw.clone();
            bad[range].fill(0);
            assert_eq!(EnrollmentQr::from_bytes(&bad).err(), Some(Error::InvalidField));
        }
        for (at, value) in [(4, b'1'), (5, 3), (56, 0), (57, 0xff)] {
            let mut bad = raw.clone();
            bad[at] = value;
            assert!(EnrollmentQr::from_bytes(&bad).is_err());
        }
        raw.push(0);
        assert_eq!(EnrollmentQr::from_bytes(&raw).err(), Some(Error::Length));
        let uri = qr.to_uri();
        let encoded = uri.strip_prefix(URI_PREFIX).unwrap();
        for legacy in ["r9enroll://v1/", "r9enroll://v2/"] {
            assert_eq!(
                EnrollmentQr::from_uri(&format!("{legacy}{encoded}")).err(),
                Some(Error::InvalidBase64)
            );
        }
        for suffix in ["=", "==junk", " ", "+", "/", "\n"] {
            assert_eq!(
                EnrollmentQr::from_uri(&format!("{}{suffix}", uri.as_str())).err(),
                Some(Error::InvalidBase64)
            );
        }
    }
    let mut uri = offline(&ParsedBundle::from_bytes(&bytes).unwrap()).to_uri();
    let last = uri.pop().unwrap();
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    uri.push(alphabet.as_bytes()[alphabet.find(last).unwrap() + 1] as char);
    assert_eq!(EnrollmentQr::from_uri(&uri).err(), Some(Error::InvalidBase64));
    assert_eq!(EnrollmentQr::from_uri("r9enroll://v1/A").err(), Some(Error::InvalidBase64));
    assert_eq!(EnrollmentQr::from_uri("r9enroll://v2/A").err(), Some(Error::InvalidBase64));
}

#[test]
fn rejects_legacy_enrollment_magics_uris_and_labels() {
    let bytes = minimal();
    for legacy in [b"R9ENROL2".as_slice(), b"R9EB1\0\0\0", b"R9PP\0\0\0\0"] {
        let mut bad = bytes.clone();
        bad[..legacy.len()].copy_from_slice(legacy);
        assert_eq!(ParsedBundle::from_bytes(&bad).err(), Some(Error::Unsupported));
    }
    let mut old = offline(&ParsedBundle::from_bytes(&bytes).unwrap()).to_bytes();
    old[..5].copy_from_slice(b"R9QR2");
    assert_eq!(EnrollmentQr::from_bytes(&old).err(), Some(Error::Unsupported));
    old[..5].copy_from_slice(b"R9QR1");
    assert_eq!(EnrollmentQr::from_bytes(&old).err(), Some(Error::Unsupported));
    for legacy in ["r9enroll://v1/A", "r9enroll://AAAA", "https://example.test/A"] {
        assert!(EnrollmentQr::from_uri(legacy).is_err());
    }
    for at in 0..8 {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        assert_eq!(ParsedBundle::from_bytes(&bad).err(), Some(Error::Unsupported));
    }
    // Old file-digest label fails the offline commitment check.
    let bundle = ParsedBundle::from_bytes(&bytes).unwrap();
    let qr = offline(&bundle);
    let mut raw = qr.to_bytes().to_vec();
    let old_digest = {
        let mut hash = crypto::mac::Blake3::new();
        hash.update(b"r9 enrollment file v2\0");
        hash.update(&bytes);
        hash.finalize()
    };
    raw[93..125].copy_from_slice(&old_digest);
    let old_qr = EnrollmentQr::from_bytes(&raw).unwrap();
    assert_eq!(old_qr.check_file_commitment(&bytes), Err(Error::FileDigest));
    assert_eq!(
        EnrollmentQr::online(root(), DOMAIN, GATEWAY, peer(10), [0; 32], ENDPOINT).err(),
        Some(Error::InvalidField)
    );
}
