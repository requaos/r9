use super::*;
use alloc::vec;
use crypto::identity::*;

const HOME: Domain = Domain([1; 16]);
const EAST: Domain = Domain([2; 16]);
const WEST: Domain = Domain([3; 16]);
const SEED: [u8; 32] = [1; 32];
const PEER: [u8; 32] = [0x55; 32];
const WIDE: u64 = (1 << 53) + 1;
const IMPORT: u64 = (1 << 32) + 1;
const MAX: u64 = u64::MAX;
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };

fn pin(domain: Domain) -> RootPin {
    RootPin {
        domain,
        key: AuthorityKey {
            issuer_id: IssuerId::new(domain.0).unwrap(),
            kid: KeyId::new(0x2345).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[domain.0[0]; 32]),
        },
    }
}

fn uid(n: u64) -> Uid {
    Uid::new(n).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

// Synthetic post-verification snapshot until `users` can authenticate wide rows.
fn labels() -> VerifiedLabels {
    VerifiedLabels {
        pin: pin(HOME),
        sequence: 11,
        users: vec![
            (uid(1), "one".into()),
            (uid(u32::MAX.into()), "west".into()),
            (uid(WIDE), "wide".into()),
            (uid(MAX), "east".into()),
        ],
        groups: vec![(Gid(1), "low".into()), (Gid(IMPORT), "import".into())],
    }
}

fn policy() -> Policy {
    let allowed = || set(&[0, 1, 63, 64, IMPORT, MAX]);
    let provider = |slot, origin| Provider { slot, origin, enabled: true, ceiling: allowed() };
    let mapping = |slot, id, mapped| Mapping {
        slot,
        uid: uid(id),
        mapped_uid: uid(mapped),
        projected: allowed(),
    };
    Policy {
        domain: HOME,
        sequence: WIDE,
        issued_epoch: 7,
        min_valid_epoch: 2,
        providers: vec![provider(0, HOME), provider(513, EAST), provider(2, WEST)],
        mappings: vec![
            mapping(0, WIDE, WIDE),
            mapping(513, WIDE, MAX),
            mapping(0, 1, 1),
            mapping(2, WIDE, u32::MAX.into()),
        ],
        projections: vec![
            Projection { slot: 513, origin: Gid(MAX), serving: Gid(IMPORT) },
            Projection { slot: 2, origin: Gid(MAX), serving: Gid(1) },
            Projection { slot: 513, origin: Gid(1), serving: Gid(1) },
        ],
    }
}

fn credential(domain: Domain, id: u64, grants: &[u64]) -> ParsedCredential {
    let key = pin(domain).key;
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: key.issuer_id,
            serial: Serial::new(MAX).unwrap(),
        },
        issuer_kid: key.kid,
        valid_from: 3,
        expires: 12,
        static_x25519_pub: PEER,
        subject: Subject::User(uid(id)),
    };
    let leaf = BundledCertificate::sign(fields, &set(grants), &[domain.0[0]; 32]).unwrap();
    let bytes = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
    ParsedCredential::from_bytes(&bytes).unwrap()
}

fn verified(credential: &ParsedCredential) -> VerifiedCredential<'_> {
    let domain = credential.leaf().fields.reference.domain;
    let root = pin(domain);
    let crl = CrlFields { seq: 1, min_valid_epoch: 2, current_epoch: 7 }
        .sign(&root, &set(&[]), &[], &[domain.0[0]; 32])
        .unwrap();
    let state = CrlState::restore(VerifiedCrl::verify(&crl, &root, 100).unwrap());
    credential.verify(&root, &PEER, 7, &state.fresh(101).unwrap()).unwrap()
}

#[test]
fn deterministic_image_resolves_full_width_principals_and_domain_local_projections() {
    let directory = labels();
    let mut input = policy();
    input.mappings[2].projected = set(&[1]);
    let image = input.clone().sign(&directory, &SEED, LIMITS).unwrap();
    input.providers.reverse();
    input.mappings.reverse();
    input.projections.reverse();
    assert_eq!(input.sign(&directory, &SEED, LIMITS).unwrap(), image);
    let p = GroupPolicy::verify(&image, &pin(HOME), 7, WIDE, LIMITS).unwrap();
    assert_eq!(p.group_id(HOME, "import"), Some(Gid(IMPORT)));
    assert_eq!(p.group_id(EAST, "import"), None);
    for (domain, slot, id, mapped, name, grants, expected) in [
        (
            HOME,
            0,
            WIDE,
            WIDE,
            "wide",
            &[0, 1, 63, 64, IMPORT, MAX][..],
            &[0, 1, 63, 64, IMPORT, MAX][..],
        ),
        (HOME, 0, 1, 1, "one", &[1, IMPORT], &[1]),
        (EAST, 513, WIDE, MAX, "east", &[MAX], &[IMPORT]),
        (WEST, 2, WIDE, u32::MAX.into(), "west", &[MAX], &[1]),
        (EAST, 513, WIDE, MAX, "east", &[1, IMPORT], &[1]),
        (EAST, 513, WIDE, MAX, "east", &[IMPORT], &[]),
    ] {
        let c = credential(domain, id, grants);
        let v = verified(&c);
        let e = p.resolve(slot, &v).unwrap();
        assert_eq!(e.origin(), Principal::User(domain, uid(id)));
        assert_eq!(e.mapped(), Principal::User(HOME, uid(mapped)));
        assert_eq!(e.user_name(), name);
        assert_eq!(e.effective().1.iter().collect::<Vec<_>>(), expected);
        assert_eq!(e.allows_import(HOME), expected.contains(&IMPORT));
        assert!(!e.allows_import(EAST));
    }
    let missing = credential(EAST, 1, &[MAX]);
    assert!(matches!(p.resolve(513, &verified(&missing)), Err(Error::Unmapped)));
    assert!(matches!(p.resolve(2, &verified(&missing)), Err(Error::ProviderDenied)));
}

#[test]
fn no_label_or_either_empty_ceiling_denies_named_import() {
    let c = credential(EAST, WIDE, &[MAX]);
    let v = verified(&c);
    for case in 0..3 {
        let mut directory = labels();
        let mut input = policy();
        match case {
            0 => directory.groups.clear(),
            1 => input.providers[1].ceiling = set(&[]),
            _ => input.mappings[1].projected = set(&[]),
        }
        let image = input.sign(&directory, &SEED, LIMITS).unwrap();
        let p = directory.verify_policy(&image, 7, WIDE, LIMITS).unwrap();
        let e = p.resolve(513, &v).unwrap();
        assert_eq!(e.contains(HOME, Gid(IMPORT)), case == 0);
        assert!(!e.allows_import(HOME));
    }
}

#[test]
fn refuse_missing_or_ambiguous_mappings_and_projections() {
    let directory = labels();
    for change in [
        |p: &mut Policy| p.mappings[1].mapped_uid = uid(7),
        |p: &mut Policy| p.mappings[1].mapped_uid = uid(WIDE),
        |p: &mut Policy| p.mappings[1].slot = 0,
        |p: &mut Policy| p.mappings[1].slot = 42,
        |p: &mut Policy| p.providers[1].origin = WEST,
        |p: &mut Policy| p.providers[1].slot = 2,
        |p: &mut Policy| p.projections[1].slot = 513,
        |p: &mut Policy| p.projections[1].slot = 0,
        |p: &mut Policy| p.projections[1].slot = 42,
        |p: &mut Policy| p.min_valid_epoch = 8,
        |p: &mut Policy| p.domain = WEST,
    ] {
        let mut input = policy();
        change(&mut input);
        assert!(input.sign(&directory, &SEED, LIMITS).is_err());
    }
    let mut duplicate = labels();
    duplicate.groups[0].1 = "import".into();
    assert_eq!(policy().sign(&duplicate, &SEED, LIMITS), Err(Error::Collision));
}

#[test]
fn agreement_rejects_an_independently_valid_but_different_snapshot() {
    let directory = labels();
    let image = policy().sign(&directory, &SEED, LIMITS).unwrap();
    let mut renamed = labels();
    renamed.users[3].1 = "renamed".into();
    let mut rebound = labels();
    rebound.groups[1].0 = Gid(MAX);
    let mut missing = labels();
    missing.groups.clear();
    for other in [renamed, rebound, missing] {
        assert!(matches!(
            other.verify_policy(&image, 7, WIDE, LIMITS),
            Err(Error::InvalidDirectory)
        ));
    }
    assert_eq!(policy().sign(&directory, &[9; 32], LIMITS), Err(Error::UntrustedPolicy));
}

#[test]
fn image_and_all_referenced_frames_are_admitted_under_reader_limits() {
    let directory = labels();
    let image = policy().sign(&directory, &SEED, LIMITS).unwrap();
    let mut limits = LIMITS;
    limits.image_bytes = image.len();
    limits.sets.members = 7 * 6;
    assert_eq!(policy().sign(&directory, &SEED, limits).unwrap(), image);
    limits.image_bytes -= 1;
    assert_eq!(policy().sign(&directory, &SEED, limits), Err(Error::Limit));
    limits.image_bytes += 1;
    limits.sets.members -= 1;
    assert_eq!(
        policy().sign(&directory, &SEED, limits),
        Err(Error::Set(ds::idset64::Error::Limit))
    );
    limits = LIMITS;
    limits.referenced_bytes = 1;
    assert_eq!(policy().sign(&directory, &SEED, limits), Err(Error::Limit));
}
