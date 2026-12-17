use crypto::cert::{DalekEd25519, Ed25519Signer};
use crypto::identity::{AuthorityKey, Domain, GROUP_LIMITS, IssuerId, KeyId, RootPin, Uid};
use crypto::userdir::SignedUsersHeader;
use domctl::rbac_compile::{SignedUsers, compile_membership};
use r9_rbac::membership::writer::{IdSet64, Mapping, Policy, Provider, VerifiedLabels};
use r9_rbac::membership::{Error, PolicyLimits};

const DOMAIN: &str = "serving.test";
const SEED: [u8; 32] = [0x37; 32];
const BODY: &[u8] = b"1:alice::\n2:import::alice\n";
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 1024, referenced_bytes: 1024, sets: GROUP_LIMITS };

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
        providers: vec![Provider {
            slot: 7,
            origin: Domain::from_name("foreign.test"),
            enabled: true,
            ceiling: groups(),
        }],
        mappings: vec![Mapping {
            slot: 7,
            uid: Uid::new(u64::MAX).unwrap(),
            mapped_uid: Uid::new(2).unwrap(),
            projected: groups(),
        }],
        projections: vec![],
    };
    let users = SignedUsers { domain: DOMAIN, body, signature, min_sequence: 11 };
    compile_membership(policy, users, &pin(), &SEED, LIMITS)
}

#[test]
fn only_serving_directory_user_rows_can_supply_mapped_names() {
    let sign =
        |body| SignedUsersHeader::sign(&DalekEd25519, &SEED, 123, 11, DOMAIN, body).to_bytes();
    let sig = sign(BODY);
    let (sequence, image) = compile(BODY, &sig).unwrap();
    assert_eq!(sequence, 11);
    let labels = VerifiedLabels::verify_users(&pin(), DOMAIN, &sig, BODY, 11).unwrap();
    let policy = labels.verify_policy(&image, 5, 21, LIMITS).unwrap();
    assert_eq!(policy.group_id(pin().domain, "import"), None);
    let changed = b"1:alice::\n2:guest::\n";
    let other = VerifiedLabels::verify_users(&pin(), DOMAIN, &sign(changed), changed, 11).unwrap();
    assert!(matches!(other.verify_policy(&image, 5, 21, LIMITS), Err(Error::InvalidDirectory)));
    assert_eq!(compile(changed, &sig), Err(Error::InvalidDirectory));
    let missing = b"1:alice::\n";
    assert_eq!(compile(missing, &sign(missing)), Err(Error::Unmapped));
    let legacy = b"2:alice::\ng1:import::alice\n";
    assert_eq!(compile(legacy, &sign(legacy)), Err(Error::Unsupported));
    let wide = b"2:alice::\ng4294967297:import::alice\n";
    assert_eq!(compile(wide, &sign(wide)), Err(Error::InvalidDirectory));
}

#[test]
fn refuses_wrong_domain_key_kid_stale_and_unsigned_directory() {
    for (domain, seed, kid, seq) in [
        ("other.test", SEED, 123, 11),
        (DOMAIN, [0x33; 32], 123, 11),
        (DOMAIN, SEED, 124, 11),
        (DOMAIN, SEED, 123, 10),
    ] {
        let sig = SignedUsersHeader::sign(&DalekEd25519, &seed, kid, seq, domain, BODY).to_bytes();
        assert_eq!(compile(BODY, &sig), Err(Error::InvalidDirectory));
    }
    assert_eq!(compile(BODY, &[]), Err(Error::InvalidDirectory));
}
