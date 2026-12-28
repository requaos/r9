use super::{BEACON_SEED, DOMAIN, ISSUER, TEST_SEED, direct_credential, idset64};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::{CredentialError as Error, *};
use crypto::mac::node_id_from_pubkey;
use ds::idset64::{Error as SetError, IdSet64};

const SUB_SEED: [u8; 32] = [0x53; 32];
const WIDE: u64 = (1 << 32) + 42;
const USER: u64 = (1 << 53) + 1;
const FRAME: usize = 16 + CERT_LEN;

fn domain() -> Domain {
    Domain::from_name(DOMAIN)
}

fn peer() -> [u8; 32] {
    let mut key = [0; 32];
    key[0] = 9;
    key
}

fn key(id: [u8; 16], seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new(id).unwrap(),
        kid: KeyId::new(7).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn root() -> RootPin {
    RootPin { domain: domain(), key: key(ISSUER, &TEST_SEED) }
}

fn fields(issuer: AuthorityKey, subject: Subject) -> CertificateFields {
    CertificateFields {
        reference: CertificateRef {
            domain: domain(),
            issuer_id: issuer.issuer_id,
            serial: Serial::new(WIDE).unwrap(),
        },
        issuer_kid: issuer.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: peer(),
        beacon_signing_pub: match subject {
            Subject::Authority(_) => [0; 32],
            Subject::Node | Subject::User(_) => DalekEd25519.pubkey_from_seed(&BEACON_SEED),
        },
        subject,
    }
}

fn user() -> Subject {
    Subject::User(Uid::new(USER).unwrap())
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

struct Snapshot {
    domain: Domain,
    floor: u16,
    certificate: Option<CertificateRef>,
    user: Option<(Domain, Uid)>,
}

fn snapshot() -> Snapshot {
    Snapshot { domain: domain(), floor: 1, certificate: None, user: None }
}

impl Revocations for Snapshot {
    fn domain(&self) -> Domain {
        self.domain
    }
    fn min_valid_epoch(&self) -> u16 {
        self.floor
    }
    fn is_certificate_revoked(&self, reference: CertificateRef) -> bool {
        self.certificate == Some(reference)
    }
    fn is_user_revoked(&self, domain: Domain, uid: Uid) -> bool {
        self.user == Some((domain, uid))
    }
}

fn direct(groups: &IdSet64) -> ParsedCredential {
    let leaf = BundledCertificate::sign(fields(root().key, user()), groups, &TEST_SEED).unwrap();
    ParsedCredential::new(leaf, None).unwrap()
}

fn delegated(groups: &IdSet64, ceiling: &IdSet64) -> ParsedCredential {
    let sub = key([0x22; 16], &SUB_SEED);
    let mut parent = fields(root().key, Subject::Authority(sub));
    parent.static_x25519_pub[0] = 10;
    parent.expires = 20;
    let mut leaf = fields(sub, user());
    leaf.valid_from = 2;
    let leaf = BundledCertificate::sign(leaf, groups, &SUB_SEED).unwrap();
    let signed = BundledCertificate::sign(parent, ceiling, &TEST_SEED).unwrap().to_bytes().unwrap();
    let received = BundledCertificate::from_bytes(&signed).unwrap();
    ParsedCredential::new(leaf, Some(received)).unwrap()
}

#[test]
fn login_uid_and_serial_boundaries_do_not_share_low_bits() {
    use crypto::identity::login::{ParsedLogin, SessionId};
    let groups = set(&[0, 63, 64, 1u64 << 32, (1u64 << 32) + 1, u64::MAX]);
    let mut readbacks = std::collections::BTreeSet::new();
    for n in [1, 1 << 31, (1 << 32) - 1, 1 << 32, (1 << 32) + 1, (1 << 63), u64::MAX] {
        let mut fields = fields(root().key, Subject::User(Uid::new(n).unwrap()));
        fields.reference.serial = Serial::new(n).unwrap();
        let leaf = BundledCertificate::sign(fields, &groups, &TEST_SEED).unwrap();
        let credential = ParsedCredential::new(leaf, None).unwrap();
        let bytes =
            ParsedLogin::encode(&credential, SessionId([7; 16]), domain(), &groups).unwrap();
        let parsed = ParsedLogin::decode(&bytes).unwrap();
        assert_eq!(parsed.login.uid.get(), n);
        assert_eq!(parsed.login.leaf.serial.get(), n);
        assert!(readbacks.insert(parsed.login.to_text()));
    }
    for invalid in ["0", "-1", "18446744073709551616"] {
        assert!(invalid.parse::<Uid>().is_err());
        assert!(invalid.parse::<Serial>().is_err());
    }
}

#[test]
fn login_exact_vectors_and_issuer_qualified_bindings() {
    use crypto::identity::login::{ParsedLogin, SessionId};
    use crypto::mac::Blake3;
    let sid = SessionId([0x92; 16]);
    for case in idset64::vectors() {
        let credential = direct_credential(&case.wire, WIDE, Some(USER));
        let mut hash = Blake3::new();
        hash.update(b"r9 mesh groups\0");
        hash.update(&domain().0);
        hash.update(&case.wire);
        let mut golden = b"R9LOGIN\0".to_vec();
        golden
            .extend_from_slice(&((128 + credential.len() + case.wire.len()) as u32).to_le_bytes());
        golden.extend_from_slice(&(credential.len() as u32).to_le_bytes());
        golden.extend_from_slice(&domain().0);
        golden.extend_from_slice(&ISSUER);
        golden.extend_from_slice(&WIDE.to_le_bytes());
        golden.extend_from_slice(&USER.to_le_bytes());
        golden.extend_from_slice(&sid.0);
        golden.extend_from_slice(&hash.finalize());
        golden.extend_from_slice(&domain().0);
        golden.extend_from_slice(&credential);
        golden.extend_from_slice(&case.wire);
        let groups = set(&case.ids);
        let encoded = ParsedLogin::encode(&direct(&groups), sid, domain(), &groups).unwrap();
        assert_eq!(encoded, golden, "{}", case.name);
        let mut old_magic = golden.clone();
        old_magic[..8].copy_from_slice(b"R9LOGIN3");
        assert!(ParsedLogin::decode(&old_magic).is_err(), "{}", case.name);
        let parsed = ParsedLogin::decode(&golden).unwrap();
        assert_eq!(parsed.login.sid, sid);
        assert_eq!(parsed.login.uid.get(), USER);
        assert_eq!(parsed.login.leaf.serial.get(), WIDE);
        assert!(parsed.effective.iter().eq(case.ids));
        for at in [0, 8, 12, 16, 32, 52, 60, 80, 112, golden.len() - 1] {
            golden[at] ^= 1;
            assert!(ParsedLogin::decode(&golden).is_err());
            golden[at] ^= 1;
        }
        golden[64..80].fill(0);
        assert!(ParsedLogin::decode(&golden).is_err());
    }
    let granted = set(&[0, 63, 64, WIDE, u64::MAX]);
    let effective = set(&[64, WIDE]);
    let bytes =
        ParsedLogin::encode(&delegated(&granted, &granted), sid, domain(), &effective).unwrap();
    let parsed = ParsedLogin::decode(&bytes).unwrap();
    let ca = parsed.login.parent.unwrap();
    assert_eq!(ca.serial, parsed.login.leaf.serial);
    assert_ne!(ca.issuer_id, parsed.login.leaf.issuer_id);
    assert!(parsed.effective.iter().eq([64, WIDE]));
}

#[test]
fn direct_matches_independent_signed_vectors() {
    for case in idset64::vectors() {
        let bytes = direct_credential(&case.wire, WIDE, Some(USER));
        assert_eq!(direct(&set(&case.ids)).to_bytes().unwrap(), bytes, "{}", case.name);
        let parsed = ParsedCredential::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.to_bytes().unwrap(), bytes);
        assert_eq!(parsed.leaf().to_bytes(), bytes[16..FRAME]);
        let verified = parsed.verify(&root(), &peer(), 1, &snapshot()).unwrap();
        assert_eq!(verified.principal(), Principal::User(domain(), Uid::new(USER).unwrap()));
        assert_eq!(verified.leaf().fields.reference.serial.get(), WIDE);
        assert!(verified.authority().is_none());
        assert!(verified.granted_groups().iter().eq(case.ids));
    }
}

#[test]
fn empty_node_grant_is_present_and_distinct_from_user() {
    let mut fields = fields(root().key, Subject::Node);
    fields.static_x25519_pub[0] = 10;
    fields.reference.serial = Serial::new(u64::MAX).unwrap();
    let node = BundledCertificate::sign(fields, &IdSet64::new(), &TEST_SEED).unwrap();
    let beacon = DalekEd25519.pubkey_from_seed(&BEACON_SEED);
    assert_eq!(node.certificate().beacon_signing_pub(), Some(&beacon));
    let cert = node.certificate().to_bytes();
    assert_eq!(cert[4], 0);
    assert_eq!(cert[5], 1);
    assert_eq!(&cert[144..176], &beacon);
    assert_eq!(&cert[176..192], &[0; 16]);
    let bytes = ParsedCredential::new(node, None).unwrap().to_bytes().unwrap();
    assert_eq!(bytes.len(), 304);
    let parsed = ParsedCredential::from_bytes(&bytes).unwrap();
    let key = fields.static_x25519_pub;
    let verified = parsed.verify(&root(), &key, 100, &snapshot()).unwrap();
    assert_eq!(verified.principal(), Principal::Node(domain(), NodeId(node_id_from_pubkey(&key))));
    assert!(verified.granted_groups().is_empty());
    assert_eq!(verified.leaf().fields.reference.serial.get(), u64::MAX);
    let user = direct_credential(&bytes[FRAME..], u64::MAX, Some(u64::MAX));
    let parsed = ParsedCredential::from_bytes(&user).unwrap();
    let verified = parsed.verify(&root(), &peer(), 100, &snapshot()).unwrap();
    assert_eq!(verified.principal(), Principal::User(domain(), Uid::new(u64::MAX).unwrap()));
}

#[test]
fn verification_requires_exact_trust_and_peer_bindings() {
    let parsed = direct(&set(&[0, 63, 64, WIDE]));
    let check =
        |pin: RootPin, key, epoch, crl: Snapshot| parsed.verify(&pin, &key, epoch, &crl).err();
    assert_eq!(check(root(), peer(), 0, snapshot()), Some(Error::OutsideValidity));
    assert_eq!(check(root(), peer(), 101, snapshot()), Some(Error::OutsideValidity));
    assert_eq!(check(root(), [1; 32], 5, snapshot()), Some(Error::KeyBinding));
    let other = Domain([3; 16]);
    assert_eq!(
        check(RootPin { domain: other, ..root() }, peer(), 5, snapshot()),
        Some(Error::DomainMismatch)
    );
    assert_eq!(
        check(root(), peer(), 5, Snapshot { domain: other, ..snapshot() }),
        Some(Error::DomainMismatch)
    );
    let mut pin = root();
    pin.key.kid = KeyId::new(8).unwrap();
    assert_eq!(check(pin, peer(), 5, snapshot()), Some(Error::IssuerMismatch));
    pin.key = key([0x22; 16], &TEST_SEED);
    assert_eq!(check(pin, peer(), 5, snapshot()), Some(Error::IssuerMismatch));
    pin.key = key(ISSUER, &SUB_SEED);
    assert_eq!(check(pin, peer(), 5, snapshot()), Some(Error::Signature));
    let verified = parsed.verify(&root(), &peer(), 5, &snapshot()).unwrap();
    for gid in [0, 63, 64, WIDE] {
        assert!(verified.grants_group(domain(), Gid(gid)));
        assert!(!verified.grants_group(other, Gid(gid)));
    }
    assert!(!verified.grants_group(domain(), Gid(42)));
}

#[test]
fn chain_preserves_issuer_local_serials_and_checks_ancestry() {
    let bytes = delegated(&set(&[64, WIDE]), &set(&[0, 64, WIDE])).to_bytes().unwrap();
    let parsed = ParsedCredential::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.to_bytes().unwrap(), bytes);
    let verified = parsed.verify(&root(), &peer(), 20, &snapshot()).unwrap();
    let leaf = verified.leaf().fields.reference;
    let parent = verified.authority().unwrap().fields.reference;
    assert_eq!(leaf.serial, parent.serial);
    assert_ne!(leaf.issuer_id, parent.issuer_id);
    assert_eq!(parent.issuer_id, root().key.issuer_id);
    assert!(!verified.grants_group(domain(), Gid(0)));
    let mut crl = snapshot();
    for reference in [leaf, parent] {
        crl.certificate = Some(reference);
        assert_eq!(
            parsed.verify(&root(), &peer(), 5, &crl).err(),
            Some(Error::RevokedCertificate(reference))
        );
    }
    crl.certificate = Some(CertificateRef { serial: Serial::new(42).unwrap(), ..leaf });
    crl.user = Some((domain(), Uid::new(1).unwrap()));
    parsed.verify(&root(), &peer(), 5, &crl).unwrap();
    let uid = Uid::new(USER).unwrap();
    crl.user = Some((domain(), uid));
    assert_eq!(
        parsed.verify(&root(), &peer(), 5, &crl).err(),
        Some(Error::RevokedUser(domain(), uid))
    );
    crl.user = None;
    crl.floor = 2;
    assert_eq!(parsed.verify(&root(), &peer(), 5, &crl).err(), Some(Error::BelowEpochFloor));
    assert_eq!(
        parsed.verify(&root(), &peer(), 21, &snapshot()).err(),
        Some(Error::OutsideValidity)
    );
    let excessive = delegated(&set(&[WIDE]), &set(&[42]));
    assert_eq!(
        excessive.verify(&root(), &peer(), 5, &snapshot()).err(),
        Some(Error::GroupEscalation)
    );
}

#[test]
fn rotation_changes_the_pin_but_not_the_revocation_namespace() {
    let old = direct(&IdSet64::new());
    let mut successor = root();
    successor.key = key(ISSUER, &[0x71; 32]);
    successor.key.kid = KeyId::new(8).unwrap();
    let mut fields = fields(successor.key, user());
    fields.reference.serial = Serial::new(WIDE + 1).unwrap();
    let signed = BundledCertificate::sign(fields, &IdSet64::new(), &[0x71; 32]).unwrap();
    let new = ParsedCredential::new(signed, None).unwrap();
    let revoked = old.leaf().fields.reference;
    let crl = Snapshot { certificate: Some(revoked), ..snapshot() };
    assert_eq!(
        old.verify(&root(), &peer(), 5, &crl).err(),
        Some(Error::RevokedCertificate(revoked))
    );
    assert_eq!(old.verify(&successor, &peer(), 5, &crl).err(), Some(Error::IssuerMismatch));
    let verified = new.verify(&successor, &peer(), 5, &crl).unwrap();
    assert_eq!(verified.leaf().fields.reference.issuer_id, revoked.issuer_id);
}

fn fix_total(bytes: &mut [u8]) {
    let len = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
}

#[test]
fn malformed_envelopes_and_authorities_are_rejected() {
    let empty = IdSet64::new();
    let bytes = delegated(&empty, &empty).to_bytes().unwrap();
    let parent = FRAME + 32;
    for end in 0..bytes.len() {
        let mut short = bytes[..end].to_vec();
        if end >= 16 {
            fix_total(&mut short);
        }
        assert!(ParsedCredential::from_bytes(&short).is_err(), "{end}");
    }
    let mut extra = bytes.clone();
    extra.push(0);
    fix_total(&mut extra);
    assert!(ParsedCredential::from_bytes(&extra).is_err());
    for at in [
        0,
        7,
        8,
        12,
        13,
        15,
        16,
        20,
        21,
        22,
        24,
        30,
        16 + 32,
        16 + 64,
        16 + 80,
        16 + 144,
        16 + 160,
        parent + 5,
        parent + 8,
        parent + 14,
        parent + 16,
        parent + 56,
        parent + 64,
        parent + 80,
        parent + 144,
        parent + 160,
    ] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        assert!(ParsedCredential::from_bytes(&bad).is_err(), "{at}");
    }
    for at in [14, 16 + 4, 16 + 112, 16 + 176, parent + 4, parent + 112] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        assert!(ParsedCredential::from_bytes(&bad).is_err(), "{at}");
    }
    for at in [16 + 192, parent + 192] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        let parsed = ParsedCredential::from_bytes(&bad).unwrap();
        assert_eq!(parsed.verify(&root(), &peer(), 5, &snapshot()).err(), Some(Error::Signature));
    }
    let mut bare = bytes[..parent].to_vec();
    bare[12] = 1;
    fix_total(&mut bare);
    let parsed = ParsedCredential::from_bytes(&bare).unwrap();
    assert_eq!(parsed.verify(&root(), &peer(), 5, &snapshot()).err(), Some(Error::IssuerMismatch));
    let mut only_parent = bytes;
    only_parent.drain(16..parent);
    only_parent[12] = 1;
    fix_total(&mut only_parent);
    assert!(ParsedCredential::from_bytes(&only_parent).is_err());
}

#[test]
fn strict_certificate_fields_and_no_legacy_reader() {
    let cert = direct(&IdSet64::new()).leaf().to_bytes();
    for flags in [0, 1, 2, 4, 5, 7, 255] {
        let mut bad = cert;
        bad[5] = flags;
        assert!(Certificate::from_bytes(&bad).is_err());
    }
    for range in [6..8, 32..48, 48..56, 56..64, 80..112, 144..176] {
        let end = range.end;
        let mut bad = cert;
        bad[range].fill(0);
        assert!(Certificate::from_bytes(&bad).is_err(), "{end}");
    }
    let mut bad = cert;
    bad[144..176].fill(0xff);
    assert_eq!(Certificate::from_bytes(&bad), Err(Error::InvalidField));
    bad = cert;
    bad[176..192].fill(1);
    assert_eq!(Certificate::from_bytes(&bad), Err(Error::InvalidField));
    bad = cert;
    bad[10] = 101;
    assert!(Certificate::from_bytes(&bad).is_err());
    for version in [1, 2, 255] {
        bad = cert;
        bad[4] = version;
        assert_eq!(Certificate::from_bytes(&bad), Err(Error::Unsupported));
    }
    assert_eq!(cert[4], 0);
    assert_eq!(&cert[144..176], &DalekEd25519.pubkey_from_seed(&BEACON_SEED));
    assert_eq!(cert[176..192], [0; 16]);
    assert!(Certificate::from_bytes(&[1; 152]).is_err());
    assert!(ParsedCredential::from_bytes(&[1; 152]).is_err());
    assert!(Certificate::from_bytes(&[0; CERT_LEN + 1]).is_err());
}

#[test]
fn old_credential_certificate_encodings_are_rejected() {
    let canonical = direct(&set(&[64, WIDE])).to_bytes().unwrap();
    assert_eq!(&canonical[..8], b"R9CRED\0\0");
    assert_eq!(&canonical[16..20], b"R9MC");
    assert_eq!(canonical[16 + 4], 0);
    assert_eq!(&canonical[16 + 144..16 + 176], &DalekEd25519.pubkey_from_seed(&BEACON_SEED));
    assert_eq!(&canonical[16 + 176..16 + 192], &[0; 16]);
    let mut old_credential = canonical.clone();
    old_credential[..8].copy_from_slice(b"R9CRED02");
    assert_eq!(ParsedCredential::from_bytes(&old_credential).err(), Some(Error::Unsupported));
    let mut old_version = canonical.clone();
    old_version[16 + 4] = 2;
    assert_eq!(ParsedCredential::from_bytes(&old_version).err(), Some(Error::Unsupported));
    let mut old_label = canonical;
    let tbs = old_label[16..16 + 192].to_vec();
    let signature = DalekEd25519.sign(&TEST_SEED, b"r9 mesh cert v2\0", &tbs);
    old_label[16 + 192..16 + 256].copy_from_slice(&signature);
    let parsed = ParsedCredential::from_bytes(&old_label).unwrap();
    assert_eq!(parsed.verify(&root(), &peer(), 1, &snapshot()).err(), Some(Error::Signature));
    let mut legacy = [0u8; 152];
    legacy[0] = 1;
    legacy[1] = 1;
    legacy[2..4].copy_from_slice(&1u16.to_le_bytes());
    legacy[4..6].copy_from_slice(&100u16.to_le_bytes());
    legacy[6..8].copy_from_slice(&7u16.to_le_bytes());
    legacy[8..12].copy_from_slice(&42u32.to_le_bytes());
    legacy[24..40].copy_from_slice(&domain().0);
    legacy[56..88].copy_from_slice(&peer());
    let legacy_tbs = legacy[..88].to_vec();
    let signature = DalekEd25519.sign(&TEST_SEED, b"r9 mesh cert sig", &legacy_tbs);
    legacy[88..].copy_from_slice(&signature);
    assert_eq!(Certificate::from_bytes(&legacy).err(), Some(Error::Length));
    assert_eq!(ParsedCredential::from_bytes(&legacy).err(), Some(Error::Unsupported));
}

#[test]
fn group_substitutions_and_signed_noncanonical_frames_fail() {
    let mut bytes = direct(&set(&[7, 8])).to_bytes().unwrap();
    let other = direct(&set(&[8, 9])).to_bytes().unwrap();
    bytes[FRAME..].copy_from_slice(&other[FRAME..]);
    assert_eq!(ParsedCredential::from_bytes(&bytes).err(), Some(Error::GroupDigest));
    bytes[16 + 112..16 + 144].copy_from_slice(&other[16 + 112..16 + 144]);
    let parsed = ParsedCredential::from_bytes(&bytes).unwrap();
    assert_eq!(parsed.verify(&root(), &peer(), 1, &snapshot()).err(), Some(Error::Signature));
    bytes[16 + 16] ^= 1;
    assert_eq!(ParsedCredential::from_bytes(&bytes).err(), Some(Error::GroupDigest));
    let mut frame = bytes[FRAME..].to_vec();
    frame[42] = 1;
    frame[48..52].copy_from_slice(&[8, 0, 1, 0]);
    let signed = direct_credential(&frame, WIDE, Some(USER));
    assert_eq!(ParsedCredential::from_bytes(&signed).err(), Some(Error::Groups(SetError::Invalid)));
    let mut chain = delegated(&set(&[7]), &set(&[7])).to_bytes().unwrap();
    *chain.last_mut().unwrap() ^= 1;
    assert_eq!(ParsedCredential::from_bytes(&chain).err(), Some(Error::GroupDigest));
}

#[test]
fn maximum_sets_are_budgeted_independently_per_certificate() {
    let mut ids: Vec<_> = (0..7 * 65536 + 8088).step_by(2).collect();
    let groups = set(&ids);
    assert_eq!(groups.encoded_len().unwrap(), 65_536);
    let bytes = delegated(&groups, &groups).to_bytes().unwrap();
    assert_eq!(bytes.len(), 131_600);
    let parsed = ParsedCredential::from_bytes(&bytes).unwrap();
    parsed.verify(&root(), &peer(), 5, &snapshot()).unwrap();
    let mut bytes = direct(&groups).to_bytes().unwrap();
    assert_eq!(bytes.len(), 65_808);
    ParsedCredential::from_bytes(&bytes).unwrap();
    bytes.push(0);
    fix_total(&mut bytes);
    assert_eq!(ParsedCredential::from_bytes(&bytes).err(), Some(Error::Limit));
    ids.push(7 * 65536 + 8088);
    assert_eq!(
        BundledCertificate::sign(fields(root().key, user()), &set(&ids), &TEST_SEED).err(),
        Some(Error::Limit)
    );
}

#[test]
fn membership_limits_apply_even_to_small_signed_frames() {
    let mut bytes = direct(&IdSet64::new()).to_bytes().unwrap();
    bytes[FRAME + 8..FRAME + 16].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(ParsedCredential::from_bytes(&bytes).err(), Some(Error::Limit));
    for (shift, count) in [(32, 2049), (16, 4097), (0, 1_048_577)] {
        let groups = set(&(0..count).map(|i| i << shift).collect::<Vec<u64>>());
        let mut frame = vec![0; groups.encoded_len().unwrap()];
        groups.encode_into(&mut frame).unwrap();
        let signed = direct_credential(&frame, WIDE, Some(USER));
        assert_eq!(
            ParsedCredential::from_bytes(&signed).err(),
            Some(Error::Groups(SetError::Limit))
        );
        assert!(BundledCertificate::sign(fields(root().key, user()), &groups, &TEST_SEED).is_err());
    }
}
