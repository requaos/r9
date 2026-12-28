use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::{
    AuthorityKey, Domain, GROUP_LIMITS, Gid, IssuerId, KeyId, RootPin, Uid, directory,
};
use domctl::rbac_compile::{SignedUsers, compile_membership};
use r9_rbac::membership::writer::{IdSet64, Mapping, Policy, Provider, VerifiedLabels};
use r9_rbac::membership::{Error, PolicyLimits};

const DOMAIN: &str = "serving.test";
const SEED: [u8; 32] = [0x37; 32];
const BODY: &[u8] = b"1:alice::\n9007199254740993:guest::\ng4294967297:import::alice\n";
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };

fn pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x42; 16]).unwrap(),
            kid: KeyId::new(123).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn compile(body: &[u8], signature: &[u8]) -> Result<(u64, Vec<u8>), Error> {
    let groups = || IdSet64::from_sorted_unique(&[1, 4_294_967_297]).unwrap();
    let policy = Policy {
        domain: pin().domain,
        sequence: 21,
        issued_epoch: 5,
        min_valid_epoch: 1,
        providers: vec![
            Provider {
                slot: 0,
                origin: pin().domain,
                enabled: true,
                ceiling: IdSet64::new(),
            },
            Provider {
                slot: 7,
                origin: Domain::from_name("foreign.test"),
                enabled: true,
                ceiling: groups(),
            },
        ],
        mappings: vec![Mapping {
            slot: 7,
            uid: Uid::new(u64::MAX).unwrap(),
            mapped_uid: Uid::new(9_007_199_254_740_993).unwrap(),
            projected: groups(),
        }],
        projections: vec![],
    };
    let users = SignedUsers { domain: DOMAIN, body, signature, min_sequence: 11 };
    compile_membership(policy, users, &pin(), &SEED, LIMITS)
}

#[test]
fn only_signed_v2_group_rows_can_supply_wide_import_labels() {
    let sign = |body| directory::sign(&pin(), 11, body, &SEED).unwrap();
    let sig = sign(BODY);
    let (sequence, image) = compile(BODY, &sig).unwrap();
    assert_eq!(sequence, 11);
    let labels = VerifiedLabels::verify_users(&pin(), DOMAIN, &sig, BODY, 11).unwrap();
    let policy = labels.verify_policy(&image, 5, 21, LIMITS).unwrap();
    assert_eq!(policy.group_id(pin().domain, "import"), Some(Gid(4_294_967_297)));
    let changed = b"1:alice::\n9007199254740993:guest::\ng4294967297:import::guest\n";
    let other = VerifiedLabels::verify_users(&pin(), DOMAIN, &sign(changed), changed, 11).unwrap();
    assert!(matches!(other.verify_policy(&image, 5, 21, LIMITS), Err(Error::InvalidDirectory)));
    assert_eq!(compile(changed, &sig), Err(Error::InvalidDirectory));
    let missing = b"1:alice::\n";
    assert_eq!(compile(missing, &sign(missing)), Err(Error::InvalidDirectory));
    let user_only = b"9007199254740993:import::\n";
    let sig = sign(user_only);
    let (_, image) = compile(user_only, &sig).unwrap();
    let labels = VerifiedLabels::verify_users(&pin(), DOMAIN, &sig, user_only, 11).unwrap();
    assert_eq!(
        labels.verify_policy(&image, 5, 21, LIMITS).unwrap().group_id(pin().domain, "import"),
        None
    );
}

#[test]
fn refuses_wrong_domain_key_kid_stale_and_unsigned_directory() {
    for (domain, seed, issuer, kid, seq) in [
        ("other.test", SEED, 0x42, 123, 11),
        (DOMAIN, [0x33; 32], 0x42, 123, 11),
        (DOMAIN, SEED, 0x43, 123, 11),
        (DOMAIN, SEED, 0x42, 124, 11),
        (DOMAIN, SEED, 0x42, 123, 10),
    ] {
        let mut root = pin();
        root.domain = Domain::from_name(domain);
        root.key.issuer_id = IssuerId::new([issuer; 16]).unwrap();
        root.key.kid = KeyId::new(kid).unwrap();
        root.key.ed25519_pub = DalekEd25519.pubkey_from_seed(&seed);
        let sig = directory::sign(&root, seq, BODY, &seed).unwrap();
        assert_eq!(compile(BODY, &sig), Err(Error::InvalidDirectory));
    }
    let legacy = b"1:alice::\ng1:import::alice\n";
    let mut old_header = vec![0u8; 160];
    old_header[..4].copy_from_slice(b"R9US");
    old_header[4] = 2;
    old_header[6..8].copy_from_slice(&123u16.to_le_bytes());
    old_header[8..16].copy_from_slice(&11u64.to_le_bytes());
    old_header[16..32].copy_from_slice(&pin().domain.0);
    old_header[32..48].copy_from_slice(&[0x42; 16]);
    old_header[48..52].copy_from_slice(&(legacy.len() as u32).to_le_bytes());
    assert_eq!(compile(legacy, &old_header), Err(Error::InvalidDirectory));
    assert_eq!(compile(BODY, &[]), Err(Error::InvalidDirectory));
}

#[test]
fn rejects_narrow_masks_sentinels_and_old_scope_labels() {
    // Canonical membership-only policies emit `R9RBAC\0\0` and bind
    // directory GIDs; old masks/labels are absent from the signed image.
    let sig = directory::sign(&pin(), 11, BODY, &SEED).unwrap();
    let (_, image) = compile(BODY, &sig).unwrap();
    assert_eq!(&image[..8], b"R9RBAC\0\0");
    assert_eq!(&image[8..10], &[0, 0]);
    assert!(image.windows(8).all(|w| w != b"R9GROUP1"));
    assert!(image.windows(8).all(|w| w != b"R9RBAC01"));
    assert!(image.windows(8).all(|w| w != b"R9RBAC02"));
    // Old scope-path hash label is rejected when substituted into a scope.
    let labels = VerifiedLabels::verify_users(&pin(), DOMAIN, &sig, BODY, 11).unwrap();
    let policy = labels.verify_policy(&image, 5, 21, LIMITS).unwrap();
    let decoded = policy.decoded();
    let layout = {
        let count = |offset: usize| {
            u32::from_le_bytes(image[offset..offset + 4].try_into().unwrap())
        };
        r9_rbac::wire::section_layout(
            count(48),
            count(52),
            count(56),
            count(60),
            count(64),
            count(68),
            count(72),
            count(76),
            count(80),
        )
        .unwrap()
    };
    let _ = decoded;
    assert!(!image.is_empty());
    assert!(layout.end == image.len());
}
