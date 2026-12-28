use crypto::key::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crypto::identity::{
    AuthorityKey, BundledCertificate, Certificate, CertificateFields, CertificateRef,
    CredentialError, Domain, Gid, IssuerId, KeyId, NodeId, ParsedCredential, Principal,
    Revocations, RootPin, Serial, Subject, Uid,
};
use ds::idset64::IdSet64;

const ROOT_SEED: [u8; 32] = [0x42; 32];
const BEACON_SEED: [u8; 32] = [0x53; 32];

fn domain() -> Domain {
    Domain::from_name("identity.test")
}

fn authority(id: [u8; 16], kid: u16, seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new(id).unwrap(),
        kid: KeyId::new(kid).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn root() -> RootPin {
    RootPin { domain: domain(), key: authority([0x11; 16], 7, &ROOT_SEED) }
}

struct Clean(Domain);

impl Revocations for Clean {
    fn domain(&self) -> Domain {
        self.0
    }
    fn min_valid_epoch(&self) -> u16 {
        0
    }
    fn is_certificate_revoked(&self, _reference: CertificateRef) -> bool {
        false
    }
    fn is_user_revoked(&self, _domain: Domain, _uid: Uid) -> bool {
        false
    }
}

fn leaf_fields(subject: Subject, beacon_pub: [u8; 32]) -> CertificateFields {
    CertificateFields {
        reference: CertificateRef {
            domain: domain(),
            issuer_id: root().key.issuer_id,
            serial: Serial::new((1 << 32) + 42).unwrap(),
        },
        issuer_kid: root().key.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: [9; 32],
        beacon_signing_pub: beacon_pub,
        subject,
    }
}

#[test]
fn decimal_ids_are_canonical_and_full_width() {
    for value in
        [1, 1 << 31, (1 << 32) - 1, 1 << 32, (1 << 32) + 1, (1 << 53) + 1, 1 << 63, u64::MAX]
    {
        let text = value.to_string();
        let uid: Uid = text.parse().unwrap();
        let serial: Serial = text.parse().unwrap();
        let gid: Gid = text.parse().unwrap();
        assert_eq!((uid.get(), serial.get(), gid.0), (value, value, value));
        assert_eq!(uid.to_string(), text);
        assert_eq!(serial.to_string(), text);
        assert_eq!(gid.to_string(), text);
    }
    assert_eq!("0".parse(), Ok(Gid(0)));
    assert!("0".parse::<Uid>().is_err());
    assert!("0".parse::<Serial>().is_err());
    assert!("0".parse::<KeyId>().is_err());
    assert_eq!("65535".parse::<KeyId>().unwrap().get(), u16::MAX);
    assert!("65536".parse::<KeyId>().is_err());
    for text in [
        "",
        "01",
        "00",
        "+1",
        "-2",
        " 1",
        "1\n",
        "0xff",
        "1.0",
        "1e4",
        "１",
        "18446744073709551616",
        "100000000000000000000",
    ] {
        assert!(text.parse::<Uid>().is_err());
        assert!(text.parse::<Serial>().is_err());
        assert!(text.parse::<Gid>().is_err());
    }
}

#[test]
fn binary_ids_are_exact_lowercase_bytes() {
    let text = "000102030405060708090a0b0c0d0eff";
    let bytes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 255];
    assert_eq!(text.parse(), Ok(Domain(bytes)));
    assert_eq!(text.parse(), Ok(NodeId(bytes)));
    assert_eq!(text.parse::<IssuerId>().unwrap().as_bytes(), &bytes);
    assert_eq!(IssuerId::new(bytes).unwrap().to_string(), text);
    assert_eq!(NodeId(bytes).to_string(), text);
    assert_eq!(Domain(bytes).to_string(), text);
    assert!("0".repeat(32).parse::<IssuerId>().is_err());
    for invalid in
        [&text[1..], &format!("0{text}"), &text.to_uppercase(), &"é".repeat(16), &"g".repeat(32)]
    {
        assert!(invalid.parse::<Domain>().is_err());
        assert!(invalid.parse::<IssuerId>().is_err());
        assert!(invalid.parse::<NodeId>().is_err());
    }
}

#[test]
fn namespaces_keep_high_bits_and_principal_kinds_distinct() {
    let domain = Domain([1; 16]);
    let other = Domain([2; 16]);
    let uid = Uid::new(u64::MAX).unwrap();
    let user = Principal::User(domain, uid);
    assert_ne!(Principal::Anonymous, user);
    assert_ne!(Principal::Node(domain, NodeId([0xff; 16])), user);
    assert_ne!(Principal::User(other, uid), user);
    assert_ne!(Principal::User(domain, Uid::new(u32::MAX.into()).unwrap()), user);
    let reference = CertificateRef {
        domain,
        issuer_id: IssuerId::new([1; 16]).unwrap(),
        serial: Serial::new(42).unwrap(),
    };
    assert_ne!(reference, CertificateRef { domain: other, ..reference });
    assert_ne!(
        reference,
        CertificateRef { issuer_id: IssuerId::new([2; 16]).unwrap(), ..reference }
    );
    assert_ne!(
        reference,
        CertificateRef { serial: Serial::new((1 << 32) + 42).unwrap(), ..reference }
    );
}

#[test]
fn canonical_certificate_and_credential_bind_beacon_key_and_layout() {
    let beacon_pub = DalekEd25519.pubkey_from_seed(&BEACON_SEED);
    let uid = Uid::new((1 << 53) + 1).unwrap();
    let groups = IdSet64::from_sorted_unique(&[0, 64, (1 << 32) + 1]).unwrap();
    let leaf =
        BundledCertificate::sign(leaf_fields(Subject::User(uid), beacon_pub), &groups, &ROOT_SEED)
            .unwrap();
    let cert = leaf.certificate().to_bytes();
    assert_eq!(cert.len(), 256);
    assert_eq!(&cert[..4], b"R9MC");
    assert_eq!(cert[4], 0);
    assert_eq!(cert[5], 3);
    assert_eq!(&cert[56..64], &uid.get().to_le_bytes());
    assert_eq!(&cert[144..176], &beacon_pub);
    assert_eq!(&cert[176..192], &[0; 16]);
    assert!(DalekEd25519.verify_strict(
        &root().key.ed25519_pub,
        b"r9 mesh cert\0",
        &cert[..192],
        cert[192..].try_into().unwrap()
    ));
    let parsed = Certificate::from_bytes(&cert).unwrap();
    assert_eq!(parsed, *leaf.certificate());
    assert_eq!(parsed.beacon_signing_pub(), Some(&beacon_pub));
    assert_eq!(parsed.fields.beacon_signing_pub(), Some(&beacon_pub));

    let node_pub = DalekEd25519.pubkey_from_seed(&[0x61; 32]);
    let node =
        BundledCertificate::sign(leaf_fields(Subject::Node, node_pub), &IdSet64::new(), &ROOT_SEED)
            .unwrap();
    let node_cert = node.certificate().to_bytes();
    assert_eq!(node_cert[5], 1);
    assert_eq!(&node_cert[56..64], &[0; 8]);
    assert_eq!(&node_cert[144..176], &node_pub);
    assert_eq!(&node_cert[176..192], &[0; 16]);
    assert_eq!(Certificate::from_bytes(&node_cert).unwrap().beacon_signing_pub(), Some(&node_pub));

    let credential = ParsedCredential::new(leaf, None).unwrap();
    let wire = credential.to_bytes().unwrap();
    assert_eq!(&wire[..8], b"R9CRED\0\0");
    assert_eq!(u32::from_le_bytes(wire[8..12].try_into().unwrap()) as usize, wire.len());
    assert_eq!(wire[12], 1);
    assert_eq!(&wire[13..16], &[0; 3]);
    assert_eq!(&wire[16..272], &cert[..]);
    let roundtrip = ParsedCredential::from_bytes(&wire).unwrap();
    let verified = roundtrip.verify(&root(), &[9; 32], 50, &Clean(domain())).unwrap();
    assert_eq!(verified.principal(), Principal::User(domain(), uid));
}

#[test]
fn authority_certificate_keeps_subject_issuer_and_key_layout() {
    let sub = authority([0x22; 16], 9, &[0x73; 32]);
    let parent_fields = CertificateFields {
        reference: CertificateRef {
            domain: domain(),
            issuer_id: root().key.issuer_id,
            serial: Serial::new(7).unwrap(),
        },
        issuer_kid: root().key.kid,
        valid_from: 1,
        expires: 20,
        static_x25519_pub: [10; 32],
        beacon_signing_pub: [0; 32],
        subject: Subject::Authority(sub),
    };
    let parent = BundledCertificate::sign(parent_fields, &IdSet64::new(), &ROOT_SEED).unwrap();
    let parent_cert = parent.certificate().to_bytes();
    assert_eq!(parent_cert[4], 0);
    assert_eq!(parent_cert[5], 4);
    assert_eq!(&parent_cert[144..160], sub.issuer_id.as_bytes());
    assert_eq!(&parent_cert[160..192], &sub.ed25519_pub);
    assert!(parent.certificate().beacon_signing_pub().is_none());
    assert_eq!(Certificate::from_bytes(&parent_cert).unwrap(), *parent.certificate());

    let beacon_pub = DalekEd25519.pubkey_from_seed(&BEACON_SEED);
    let mut leaf_fields = leaf_fields(Subject::User(Uid::new((1 << 53) + 1).unwrap()), beacon_pub);
    leaf_fields.reference.issuer_id = sub.issuer_id;
    leaf_fields.issuer_kid = sub.kid;
    leaf_fields.reference.serial = Serial::new(42).unwrap();
    leaf_fields.valid_from = 2;
    let leaf = BundledCertificate::sign(leaf_fields, &IdSet64::new(), &[0x73; 32]).unwrap();
    let delegated = ParsedCredential::new(leaf, Some(parent)).unwrap();
    let bytes = delegated.to_bytes().unwrap();
    assert_eq!(bytes[12], 2);
    let parsed = ParsedCredential::from_bytes(&bytes).unwrap();
    let verified = parsed.verify(&root(), &[9; 32], 5, &Clean(domain())).unwrap();
    assert_eq!(verified.principal(), Principal::User(domain(), Uid::new((1 << 53) + 1).unwrap()));
    assert!(verified.authority().unwrap().beacon_signing_pub().is_none());
}

#[test]
fn rejects_retired_certificate_and_credential_forms() {
    const OLD_CERT_LABEL: &[u8] = b"r9 mesh cert v2\0";
    const OLD_CRED_MAGIC: &[u8; 8] = b"R9CRED02";
    let beacon_pub = DalekEd25519.pubkey_from_seed(&BEACON_SEED);
    let uid = Uid::new((1 << 53) + 1).unwrap();
    let fields = leaf_fields(Subject::User(uid), beacon_pub);
    let leaf = BundledCertificate::sign(fields, &IdSet64::new(), &ROOT_SEED).unwrap();
    let cert = leaf.certificate().to_bytes();

    let mut old_version = cert;
    old_version[4] = 2;
    assert_eq!(Certificate::from_bytes(&old_version), Err(CredentialError::Unsupported));
    old_version[4] = 1;
    assert_eq!(Certificate::from_bytes(&old_version), Err(CredentialError::Unsupported));

    let mut old_signed = cert;
    let old_sig = DalekEd25519.sign(&ROOT_SEED, OLD_CERT_LABEL, &old_signed[..192]);
    old_signed[192..].copy_from_slice(&old_sig);
    assert!(Certificate::from_bytes(&old_signed).is_ok());
    let mut wire = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
    wire[16..16 + 256].copy_from_slice(&old_signed);
    let parsed = ParsedCredential::from_bytes(&wire).unwrap();
    assert_eq!(
        parsed.verify(&root(), &[9; 32], 50, &Clean(domain())).err(),
        Some(CredentialError::Signature)
    );

    let mut old_magic = ParsedCredential::new(
        BundledCertificate::sign(fields, &IdSet64::new(), &ROOT_SEED).unwrap(),
        None,
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    old_magic[..8].copy_from_slice(OLD_CRED_MAGIC);
    assert_eq!(ParsedCredential::from_bytes(&old_magic).err(), Some(CredentialError::Unsupported));
    assert_eq!(Certificate::from_bytes(&[0; 152]), Err(CredentialError::Length));
    assert!(ParsedCredential::from_bytes(&[0; 152]).is_err());

    let mut zero_key = cert;
    zero_key[144..176].fill(0);
    assert_eq!(Certificate::from_bytes(&zero_key), Err(CredentialError::InvalidField));
    let mut weak_key = cert;
    weak_key[144..176].fill(0);
    weak_key[144] = 1;
    assert_eq!(Certificate::from_bytes(&weak_key), Err(CredentialError::InvalidField));
    let mut reserved = cert;
    reserved[176] = 1;
    assert_eq!(Certificate::from_bytes(&reserved), Err(CredentialError::InvalidField));
    let mut invalid_fields = fields;
    invalid_fields.beacon_signing_pub = [0; 32];
    assert_eq!(
        BundledCertificate::sign(invalid_fields, &IdSet64::new(), &ROOT_SEED).err(),
        Some(CredentialError::InvalidField)
    );
}
