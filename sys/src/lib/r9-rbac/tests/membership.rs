use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::*;
use ds::idset64::{self, IdSet64, Limits};
use r9_rbac::membership::writer;
use r9_rbac::membership::{Error, GroupPolicy, PolicyLimits};

const UID: u64 = 9_007_199_254_740_993;
const IMPORT: u64 = 4_294_967_297;
const SERIAL: u64 = 4_294_967_338;
const MAX: u64 = u64::MAX;
const GROUPS: &[u64] = &[0, 63, 64, 8192, IMPORT, MAX];
fn local() -> Domain {
    Domain::from_name("local.test")
}
fn foreign() -> Domain {
    Domain::from_name("foreign.test")
}
const PEER: [u8; 32] = [0x55; 32];
const USERS: &[u8] = b"1:one::\n9007199254740993:wide::\n18446744073709551615:max::\n4294967295:guest::\ng0:zero::\ng4294967297:import::one\ng18446744073709551615:last::\n";
const DIRECTORY_SEQ: u64 = (1 << 32) + 7;
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn key(seed: u8) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([seed; 16]).unwrap(),
        kid: KeyId::new(5).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&[seed; 32]),
    }
}

fn pin(domain: Domain) -> RootPin {
    RootPin { domain, key: key(domain.0[0]) }
}

fn root_seed(domain: Domain) -> [u8; 32] {
    [domain.0[0]; 32]
}

fn directory_with(domain: Domain, body: &'static [u8], seq: u64) -> VerifiedDirectory<'static> {
    let root = pin(domain);
    let sig = directory::sign(&root, seq, body, &root_seed(domain)).unwrap();
    VerifiedDirectory::verify(&sig, body, &root, seq).unwrap()
}

fn directory(domain: Domain) -> VerifiedDirectory<'static> {
    directory_with(domain, USERS, DIRECTORY_SEQ)
}

struct Snapshot(Domain);
impl Revocations for Snapshot {
    fn domain(&self) -> Domain {
        self.0
    }
    fn min_valid_epoch(&self) -> u16 {
        1
    }
    fn is_certificate_revoked(&self, reference: CertificateRef) -> bool {
        assert_eq!(reference.domain, self.0);
        false
    }
    fn is_user_revoked(&self, domain: Domain, _: Uid) -> bool {
        assert_eq!(domain, self.0);
        false
    }
}

fn credential(
    domain: Domain,
    subject: Subject,
    grants: &[u64],
    ceiling: Option<&[u64]>,
) -> ParsedCredential {
    let sign = |issuer: u8, subject: Subject, groups: &[u64]| {
        let beacon = match subject {
            Subject::Authority(_) => [0u8; 32],
            _ => DalekEd25519.pubkey_from_seed(&[issuer.wrapping_add(17); 32]),
        };
        let fields = CertificateFields {
            reference: CertificateRef {
                domain,
                issuer_id: key(issuer).issuer_id,
                serial: Serial::new(SERIAL).unwrap(),
            },
            issuer_kid: key(issuer).kid,
            valid_from: 2,
            expires: 10,
            static_x25519_pub: PEER,
            beacon_signing_pub: beacon,
            subject,
        };
        BundledCertificate::sign(fields, &set(groups), &[issuer; 32]).unwrap()
    };
    let root = domain.0[0];
    let parent = ceiling.map(|groups| sign(root, Subject::Authority(key(3)), groups));
    let leaf = sign(if parent.is_some() { 3 } else { root }, subject, grants);
    let bytes = ParsedCredential::new(leaf, parent).unwrap().to_bytes().unwrap();
    ParsedCredential::from_bytes(&bytes).unwrap()
}

fn verified(cred: &ParsedCredential) -> VerifiedCredential<'_> {
    let domain = cred.leaf().fields.reference.domain;
    cred.verify(&pin(domain), &PEER, 4, &Snapshot(domain)).unwrap()
}

fn base_policy() -> writer::Policy {
    let allowed = || set(GROUPS);
    let provider = |slot, origin, ceiling| writer::Provider { slot, origin, enabled: true, ceiling };
    let mapping = |slot, id, mapped, projected: IdSet64| writer::Mapping {
        slot,
        uid: uid(id),
        mapped_uid: uid(mapped),
        projected,
    };
    writer::Policy {
        domain: local(),
        sequence: UID,
        issued_epoch: 3,
        min_valid_epoch: 1,
        providers: vec![
            provider(0, local(), allowed()),
            provider(7, foreign(), set(&[0, 63, IMPORT])),
        ],
        mappings: vec![
            mapping(0, 1, 1, set(&[])),
            mapping(0, UID, UID, set(&[0, 63, 64, IMPORT, MAX])),
            mapping(0, MAX, MAX, allowed()),
            mapping(7, UID, 4_294_967_295, allowed()),
        ],
        projections: vec![
            writer::Projection { slot: 7, origin: Gid(63), serving: Gid(64) },
            writer::Projection { slot: 7, origin: Gid(MAX), serving: Gid(IMPORT) },
        ],
    }
}

fn sign_policy(policy: writer::Policy) -> Vec<u8> {
    let root = pin(local());
    let seed = root_seed(local());
    let sig = directory::sign(&root, DIRECTORY_SEQ, USERS, &seed).unwrap();
    let labels =
        writer::VerifiedLabels::verify_users(&root, "local.test", &sig, USERS, 1).unwrap();
    policy.sign(&labels, &seed, LIMITS).expect("sign")
}

fn policy(image: &[u8]) -> Result<GroupPolicy<'_>, Error> {
    GroupPolicy::verify(image, &directory(local()), 4, UID, LIMITS)
}

#[test]
fn local_intersection_keeps_full_ids_and_labels_separate_from_grants() {
    let image = sign_policy(base_policy());
    let p = policy(&image).unwrap();
    assert_eq!(p.group_id(local(), "import"), Some(Gid(IMPORT)));
    assert_eq!(p.group_id(foreign(), "import"), None);
    let cred = credential(local(), Subject::User(uid(UID)), GROUPS, None);
    let v = verified(&cred);
    let e = p.resolve(0, &v).unwrap();
    assert_eq!(e.origin(), Principal::User(local(), uid(UID)));
    assert_eq!(e.mapped(), e.origin());
    assert_eq!(e.user_name(), "wide");
    assert_eq!(e.policy_sequence(), UID);
    assert_eq!(e.effective().1.iter().collect::<Vec<_>>(), [0, 63, 64, IMPORT, MAX]);
    assert!(v.grants_group(local(), Gid(8192)));
    assert!(e.allows_import(local()));
    assert!(e.allows_named(local(), "zero"));
    assert!(e.allows_named(local(), "last"));
    for missing in ["Import", "import ", "4294967297", "wide"] {
        assert!(!e.allows_named(local(), missing));
    }
    assert!(!e.allows_import(foreign()));
    assert!(!e.contains(local(), Gid(1)));
    for (id, grants, allowed) in
        [(1, GROUPS, false), (MAX, GROUPS, true), (UID, &[][..], false), (UID, &[1][..], false)]
    {
        let cred = credential(local(), Subject::User(uid(id)), grants, None);
        assert_eq!(p.resolve(0, &verified(&cred)).unwrap().allows_import(local()), allowed);
    }
}

#[test]
fn projection_requires_origin_grant_and_serving_ceiling() {
    let image = sign_policy(base_policy());
    let p = policy(&image).unwrap();
    let cred = credential(foreign(), Subject::User(uid(UID)), &[63, MAX], Some(&[63, MAX]));
    let v = verified(&cred);
    let e = p.resolve(7, &v).unwrap();
    assert_eq!(e.provider_slot(), 7);
    assert_eq!(e.origin(), Principal::User(foreign(), uid(UID)));
    assert_eq!(e.mapped(), Principal::User(local(), uid(4_294_967_295)));
    assert_eq!(e.user_name(), "guest");
    assert_eq!(e.effective().0, local());
    assert!(e.allows_import(local()));
    assert!(!e.allows_import(foreign()));
    assert_eq!(e.effective().1.iter().collect::<Vec<_>>(), [IMPORT]);
    assert_eq!(
        e.certificates(),
        (v.leaf().fields.reference, Some(v.authority().unwrap().fields.reference))
    );
    assert_ne!(e.certificates().0.issuer_id, e.certificates().1.unwrap().issuer_id);
    assert_eq!(e.certificates().0.serial.get(), SERIAL);
    let coincident = credential(foreign(), Subject::User(uid(UID)), &[0, 63, 64, IMPORT], None);
    let denied = p.resolve(7, &verified(&coincident)).unwrap();
    assert!(denied.effective().1.is_empty());
    assert!(!denied.allows_import(local()));
    let escalation = credential(foreign(), Subject::User(uid(UID)), &[MAX], Some(&[IMPORT]));
    assert!(matches!(
        escalation.verify(&pin(foreign()), &PEER, 4, &Snapshot(foreign())),
        Err(CredentialError::GroupEscalation)
    ));
}

#[test]
fn either_serving_ceiling_can_deny_an_explicit_import_projection() {
    let cred = credential(foreign(), Subject::User(uid(UID)), &[MAX], None);
    let v = verified(&cred);
    let mut original = base_policy();
    let image_empty_ceiling = sign_policy({
        original.providers[1].ceiling = set(&[]);
        original.clone()
    });
    let mut original = base_policy();
    original.mappings[3].projected = set(&[]);
    let image_empty_projection = sign_policy(original);
    for image in [image_empty_ceiling, image_empty_projection] {
        let p = policy(&image).unwrap();
        assert_eq!(p.group_id(local(), "import"), Some(Gid(IMPORT)));
        assert!(!p.resolve(7, &v).unwrap().allows_import(local()));
        assert!(v.grants_group(foreign(), Gid(MAX)));
    }
}

#[test]
fn no_provider_user_or_node_fallback() {
    let image = sign_policy(base_policy());
    let p = policy(&image).unwrap();
    let foreign_cred = credential(foreign(), Subject::User(uid(UID)), GROUPS, None);
    let local_cred = credential(local(), Subject::User(uid(UID)), GROUPS, None);
    let unmapped_cred = credential(foreign(), Subject::User(uid(MAX)), GROUPS, None);
    let node_cred = credential(local(), Subject::Node, GROUPS, None);
    assert!(matches!(p.resolve(0, &verified(&foreign_cred)), Err(Error::ProviderDenied)));
    assert!(matches!(p.resolve(7, &verified(&local_cred)), Err(Error::ProviderDenied)));
    assert!(matches!(p.resolve(8, &verified(&foreign_cred)), Err(Error::ProviderDenied)));
    assert!(matches!(p.resolve(7, &verified(&unmapped_cred)), Err(Error::Unmapped)));
    assert!(matches!(p.resolve(0, &verified(&node_cred)), Err(Error::NotUser)));
    let mut input = base_policy();
    input.providers[1].enabled = false;
    let image = sign_policy(input);
    assert!(matches!(
        policy(&image).unwrap().resolve(7, &verified(&foreign_cred)),
        Err(Error::ProviderDenied)
    ));
}

#[test]
fn directory_requires_matching_signed_current_policy() {
    let mut image = sign_policy(base_policy());
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(foreign()), 4, UID, LIMITS),
        Err(Error::UntrustedPolicy)
    ));
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(local()), 4, UID + 1, LIMITS),
        Err(Error::StalePolicy)
    ));
    image[7] = b'1';
    assert!(matches!(policy(&image), Err(Error::Unsupported)));
    image[7] = 0;
    let index = image.windows(6).position(|w| w == b"import").unwrap();
    image[index] = b'I';
    assert!(matches!(policy(&image), Err(Error::UntrustedPolicy)));
    let last = image.len() - 1;
    image[last] ^= 1;
    assert!(matches!(policy(&image), Err(Error::UntrustedPolicy)));

    let other_users = b"1:one::\n9007199254740993:wide::\n18446744073709551615:max::\n4294967295:guest::\ng0:zero::\ng4294967297:import::one\ng18446744073709551615:last::\n5:extra::\n";
    let other = directory_with(local(), other_users, DIRECTORY_SEQ);
    assert_eq!(other.sequence(), DIRECTORY_SEQ);
    let root = pin(local());
    let seed = root_seed(local());
    let sig = directory::sign(&root, DIRECTORY_SEQ, other_users, &seed).unwrap();
    let labels =
        writer::VerifiedLabels::verify_users(&root, "local.test", &sig, other_users, 1).unwrap();
    let image = base_policy().sign(&labels, &seed, LIMITS).unwrap();
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(local()), 4, UID, LIMITS),
        Err(Error::InvalidDirectory)
    ));
}

#[test]
fn trailing_bytes_are_refused() {
    let mut image = sign_policy(base_policy());
    image.push(0);
    assert!(policy(&image).is_err());
}

#[test]
fn repeated_shared_frames_charge_every_reference() {
    let root = pin(local());
    let seed = root_seed(local());
    let users = b"1:one::\n2:two::\ng64:import::\n";
    let sig = directory::sign(&root, 1, users, &seed).unwrap();
    let labels =
        writer::VerifiedLabels::verify_users(&root, "local.test", &sig, users, 1).unwrap();
    let pair = set(&[0, 1]);
    let input = writer::Policy {
        domain: local(),
        sequence: 1,
        issued_epoch: 2,
        min_valid_epoch: 1,
        providers: vec![writer::Provider {
            slot: 0,
            origin: local(),
            enabled: true,
            ceiling: pair.clone(),
        }],
        mappings: vec![
            writer::Mapping {
                slot: 0,
                uid: uid(1),
                mapped_uid: uid(1),
                projected: pair.clone(),
            },
            writer::Mapping {
                slot: 0,
                uid: uid(2),
                mapped_uid: uid(2),
                projected: pair.clone(),
            },
        ],
        projections: vec![],
    };
    let mut limits = PolicyLimits {
        image_bytes: 4096,
        referenced_bytes: 4096,
        sets: Limits { members: 6, ..GROUP_LIMITS },
    };
    let image = input.clone().sign(&labels, &seed, limits).unwrap();
    limits.sets.members -= 1;
    assert!(matches!(
        input.clone().sign(&labels, &seed, limits),
        Err(Error::Set(idset64::Error::Limit))
    ));
    let small = PolicyLimits { referenced_bytes: 1, ..LIMITS };
    assert!(matches!(
        input.sign(&labels, &seed, small),
        Err(Error::Limit)
    ));
    assert_eq!(
        GroupPolicy::verify(&image, &directory_with(local(), users, 1), 2, 1, LIMITS)
            .unwrap()
            .sequence(),
        1
    );
}
