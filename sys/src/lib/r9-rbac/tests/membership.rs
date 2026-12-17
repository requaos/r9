use crypto::cert::{DalekEd25519, Ed25519Signer};
use crypto::identity::*;
use crypto::mac::Blake3;
use ds::idset64::{self, IdSet64};
use r9_rbac::membership::{Error, GroupPolicy, PolicyLimits};

const UID: u64 = 9_007_199_254_740_993;
const IMPORT: u64 = 4_294_967_297;
const SERIAL: u64 = 4_294_967_338;
const MAX: u64 = u64::MAX;
const GROUPS: &[u64] = &[0, 63, 64, 8192, IMPORT, MAX];
const LOCAL: Domain = Domain([1; 16]);
const FOREIGN: Domain = Domain([2; 16]);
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

fn directory(domain: Domain) -> directory::VerifiedDirectory<'static> {
    let root = pin(domain);
    let sig = directory::sign(&root, DIRECTORY_SEQ, USERS, &[domain.0[0]; 32]).unwrap();
    directory::VerifiedDirectory::verify(&sig, USERS, &root, DIRECTORY_SEQ).unwrap()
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
    let sign = |issuer, subject, groups| {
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

const PROVIDER: usize = 192;
const CLAIM: usize = PROVIDER + 2 * 48;
const SCOPE: usize = CLAIM + 24;
const PRINCIPAL: usize = SCOPE + 24 + 8;
const ARENA: usize = PRINCIPAL + 4 * 40;

fn append(arena: &mut Vec<u8>, ids: &[u64]) -> [u8; 8] {
    let groups = set(ids);
    let start = arena.len();
    let len = groups.encoded_len().unwrap();
    arena.resize(start + len, 0);
    groups.encode_into(&mut arena[start..]).unwrap();
    let mut reference = [0; 8];
    reference[..4].copy_from_slice(&(start as u32).to_le_bytes());
    reference[4..].copy_from_slice(&(len as u32).to_le_bytes());
    reference
}

fn sign(image: &mut [u8]) {
    let mut hash = Blake3::new();
    hash.update(&image[192..]);
    image[96..128].copy_from_slice(&hash.finalize());
    let sig = DalekEd25519.sign(&[1; 32], b"r9 rbac hdr sig v2\0", &image[..128]);
    image[128..192].copy_from_slice(&sig);
}

fn fixture() -> Vec<u8> {
    let mut arena = b"R9GROUP1".to_vec();
    arena.extend(3u32.to_le_bytes());
    arena.extend(2u32.to_le_bytes());
    arena.extend(DIRECTORY_SEQ.to_le_bytes());
    arena.extend(crypto::mac::blake3_hash(USERS));
    arena.extend(b"\x03one\x04wide\x03max\x05guest");
    for (gid, name) in [(0, "zero"), (IMPORT, "import"), (MAX, "last")] {
        arena.extend(gid.to_le_bytes());
        arena.push(name.len() as u8);
        arena.extend(name.as_bytes());
    }
    for (source, target) in [(63u64, 64u64), (MAX, IMPORT)] {
        arena.extend(7u16.to_le_bytes());
        arena.extend(source.to_le_bytes());
        arena.extend(target.to_le_bytes());
    }
    let offset = (arena.len() as u32).to_le_bytes();
    arena.push(b'/');
    let all = append(&mut arena, GROUPS);
    let projected = append(&mut arena, &[0, 63, 64, IMPORT, MAX]);
    let foreign = append(&mut arena, &[0, 63, IMPORT]);
    let empty = append(&mut arena, &[]);
    let mut bytes = vec![0; ARENA];
    bytes[..8].copy_from_slice(b"R9RBAC02");
    bytes[8] = 2;
    bytes[10] = 5;
    bytes[16..24].copy_from_slice(&UID.to_le_bytes());
    bytes[24] = 3;
    bytes[26] = 1;
    bytes[32..48].copy_from_slice(&LOCAL.0);
    for (chunk, count) in bytes[48..72].chunks_exact_mut(4).zip([2, 1, 1, 1, 4, arena.len() as u32])
    {
        chunk.copy_from_slice(&count.to_le_bytes());
    }
    bytes[72..88].copy_from_slice(key(1).issuer_id.as_bytes());
    for (start, slot, domain, ceiling) in
        [(PROVIDER, 0, LOCAL, all), (PROVIDER + 48, 7, FOREIGN, foreign)]
    {
        let row = &mut bytes[start..start + 48];
        row[0] = slot;
        row[2..4].fill(1);
        row[4..20].copy_from_slice(&domain.0);
        row[20..28].copy_from_slice(&ceiling);
        row[32..36].copy_from_slice(&offset);
    }
    bytes[CLAIM + 2] = 1;
    bytes[CLAIM + 8..CLAIM + 16].copy_from_slice(&IMPORT.to_le_bytes());
    bytes[CLAIM + 16..CLAIM + 24].copy_from_slice(&all);
    bytes[SCOPE + 16..SCOPE + 20].copy_from_slice(&offset);
    bytes[SCOPE + 20] = 1;
    bytes[SCOPE + 26] = 1;
    bytes[SCOPE + 28] = 2;
    let users = [
        (0, 1, 1, empty),
        (0, UID, UID, projected),
        (0, MAX, MAX, all),
        (7, UID, u64::from(u32::MAX), all),
    ];
    for (row, (slot, id, mapped, groups)) in bytes[PRINCIPAL..].chunks_exact_mut(40).zip(users) {
        row[0] = slot;
        row[4..12].copy_from_slice(&id.to_le_bytes());
        row[12..20].copy_from_slice(&mapped.to_le_bytes());
        row[20..28].copy_from_slice(&groups);
        row[28..32].copy_from_slice(&offset);
    }
    bytes.extend(arena);
    sign(&mut bytes);
    bytes
}

fn policy(image: &[u8]) -> Result<GroupPolicy<'_>, Error> {
    GroupPolicy::verify(image, &directory(LOCAL), 4, UID, LIMITS)
}

#[test]
fn local_intersection_keeps_full_ids_and_labels_separate_from_grants() {
    let image = fixture();
    let p = policy(&image).unwrap();
    assert_eq!(p.group_id(LOCAL, "import"), Some(Gid(IMPORT)));
    assert_eq!(p.group_id(FOREIGN, "import"), None);
    let cred = credential(LOCAL, Subject::User(uid(UID)), GROUPS, None);
    let v = verified(&cred);
    let e = p.resolve(0, &v).unwrap();
    assert_eq!(e.origin(), Principal::User(LOCAL, uid(UID)));
    assert_eq!(e.mapped(), e.origin());
    assert_eq!(e.user_name(), "wide");
    assert_eq!(e.policy_sequence(), UID);
    assert_eq!(e.effective().1.iter().collect::<Vec<_>>(), [0, 63, 64, IMPORT, MAX]);
    assert!(v.grants_group(LOCAL, Gid(8192)));
    assert!(e.allows_import(LOCAL));
    assert!(e.allows_named(LOCAL, "zero"));
    assert!(e.allows_named(LOCAL, "last"));
    for missing in ["Import", "import ", "4294967297", "wide"] {
        assert!(!e.allows_named(LOCAL, missing));
    }
    assert!(!e.allows_import(FOREIGN));
    assert!(!e.contains(LOCAL, Gid(1)));
    for (id, grants, allowed) in
        [(1, GROUPS, false), (MAX, GROUPS, true), (UID, &[][..], false), (UID, &[1][..], false)]
    {
        let cred = credential(LOCAL, Subject::User(uid(id)), grants, None);
        assert_eq!(p.resolve(0, &verified(&cred)).unwrap().allows_import(LOCAL), allowed);
    }
}

#[test]
fn projection_requires_origin_grant_and_serving_ceiling() {
    let image = fixture();
    let p = policy(&image).unwrap();
    let cred = credential(FOREIGN, Subject::User(uid(UID)), &[63, MAX], Some(&[63, MAX]));
    let v = verified(&cred);
    let e = p.resolve(7, &v).unwrap();
    assert_eq!(e.provider_slot(), 7);
    assert_eq!(e.origin(), Principal::User(FOREIGN, uid(UID)));
    assert_eq!(e.mapped(), Principal::User(LOCAL, uid(u32::MAX.into())));
    assert_eq!(e.user_name(), "guest");
    assert_eq!(e.effective().0, LOCAL);
    assert!(e.allows_import(LOCAL));
    assert!(!e.allows_import(FOREIGN));
    assert_eq!(e.effective().1.iter().collect::<Vec<_>>(), [IMPORT]);
    assert_eq!(
        e.certificates(),
        (v.leaf().fields.reference, Some(v.authority().unwrap().fields.reference))
    );
    assert_ne!(e.certificates().0.issuer_id, e.certificates().1.unwrap().issuer_id);
    assert_eq!(e.certificates().0.serial.get(), SERIAL);
    let coincident = credential(FOREIGN, Subject::User(uid(UID)), &[0, 63, 64, IMPORT], None);
    let denied = p.resolve(7, &verified(&coincident)).unwrap();
    assert!(denied.effective().1.is_empty());
    assert!(!denied.allows_import(LOCAL));
    let escalation = credential(FOREIGN, Subject::User(uid(UID)), &[MAX], Some(&[IMPORT]));
    assert!(matches!(
        escalation.verify(&pin(FOREIGN), &PEER, 4, &Snapshot(FOREIGN)),
        Err(CredentialError::GroupEscalation)
    ));
}

#[test]
fn either_serving_ceiling_can_deny_an_explicit_import_projection() {
    let cred = credential(FOREIGN, Subject::User(uid(UID)), &[MAX], None);
    let v = verified(&cred);
    let original = fixture();
    assert!(policy(&original).unwrap().resolve(7, &v).unwrap().allows_import(LOCAL));
    for offset in [PROVIDER + 48 + 20, PRINCIPAL + 120 + 20] {
        let mut image = original.clone();
        image.copy_within(PRINCIPAL + 20..PRINCIPAL + 28, offset);
        sign(&mut image);
        let p = policy(&image).unwrap();
        assert_eq!(p.group_id(LOCAL, "import"), Some(Gid(IMPORT)));
        assert!(!p.resolve(7, &v).unwrap().allows_import(LOCAL));
        assert!(v.grants_group(FOREIGN, Gid(MAX)));
    }
}

#[test]
fn no_provider_user_or_node_fallback() {
    let mut image = fixture();
    let p = policy(&image).unwrap();
    let foreign = credential(FOREIGN, Subject::User(uid(UID)), GROUPS, None);
    let local = credential(LOCAL, Subject::User(uid(UID)), GROUPS, None);
    let unmapped = credential(FOREIGN, Subject::User(uid(MAX)), GROUPS, None);
    let node = credential(LOCAL, Subject::Node, GROUPS, None);
    assert!(matches!(p.resolve(0, &verified(&foreign)), Err(Error::ProviderDenied)));
    assert!(matches!(p.resolve(7, &verified(&local)), Err(Error::ProviderDenied)));
    assert!(matches!(p.resolve(8, &verified(&foreign)), Err(Error::ProviderDenied)));
    assert!(matches!(p.resolve(7, &verified(&unmapped)), Err(Error::Unmapped)));
    assert!(matches!(p.resolve(0, &verified(&node)), Err(Error::NotUser)));
    image[PROVIDER + 48 + 2] = 0;
    sign(&mut image);
    assert!(matches!(
        policy(&image).unwrap().resolve(7, &verified(&foreign)),
        Err(Error::ProviderDenied)
    ));
}

#[test]
fn directory_requires_matching_signed_current_policy() {
    let mut image = fixture();
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(FOREIGN), 4, UID, LIMITS),
        Err(Error::UntrustedPolicy)
    ));
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(LOCAL), 4, UID + 1, LIMITS),
        Err(Error::StalePolicy)
    ));
    image[7] = b'1';
    assert!(matches!(policy(&image), Err(Error::Unsupported)));
    image[7] = b'2';
    let index = image.windows(6).position(|w| w == b"import").unwrap();
    image[index] = b'I';
    assert!(matches!(policy(&image), Err(Error::UntrustedPolicy)));
    sign(&mut image);
    assert!(matches!(policy(&image), Err(Error::InvalidDirectory)));
    image[128] ^= 1;
    assert!(matches!(policy(&image), Err(Error::UntrustedPolicy)));
}

#[test]
fn signed_collisions_malformed_records_and_bad_arena_references_are_refused() {
    let image = fixture();
    for (offset, data) in [
        (ARENA, &b"X"[..]),
        (ARENA + 8, &u32::MAX.to_le_bytes()),
        (ARENA + 12, &u32::MAX.to_le_bytes()),
        (ARENA + 16, &7u64.to_le_bytes()),
        (ARENA + 24, &[0; 32]),
        (ARENA + 56, &[0]),
        (ARENA + 61, b"swap"),
        (PRINCIPAL + 40 + 4, &1u64.to_le_bytes()),
        (PRINCIPAL + 120 + 12, &UID.to_le_bytes()),
        (PRINCIPAL + 120 + 12, &0u64.to_le_bytes()),
        (PROVIDER + 48 + 4, &LOCAL.0),
        (PROVIDER + 24, &0u32.to_le_bytes()),
        (PROVIDER + 32, &u32::MAX.to_le_bytes()),
        (CLAIM + 4, &[1]),
        (CLAIM + 20, &u32::MAX.to_le_bytes()),
        (SCOPE + 16, &0u32.to_le_bytes()),
        (PRINCIPAL + 20, &u32::MAX.to_le_bytes()),
        (PRINCIPAL + 32, &u32::MAX.to_le_bytes()),
        (PRINCIPAL + 36, &u32::MAX.to_le_bytes()),
        (64, &u32::MAX.to_le_bytes()),
    ] {
        let mut candidate = image.clone();
        candidate[offset..offset + data.len()].copy_from_slice(data);
        sign(&mut candidate);
        assert!(policy(&candidate).is_err(), "offset {offset}");
    }
    let mut trailing = image;
    trailing.push(0);
    sign(&mut trailing);
    assert!(matches!(policy(&trailing), Err(Error::Bounds)));
}

#[test]
fn repeated_shared_frames_charge_every_reference() {
    let image = fixture();
    let mut limits = LIMITS;
    // Four uses of GROUPS (two principal rows, one provider and one claim),
    // plus one provider with three and one principal with five members.
    limits.sets.members = 32;
    GroupPolicy::verify(&image, &directory(LOCAL), 4, UID, limits).unwrap();
    limits.sets.members -= 1;
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(LOCAL), 4, UID, limits),
        Err(Error::Set(idset64::Error::Limit))
    ));
    let small = PolicyLimits { referenced_bytes: 1, ..LIMITS };
    assert!(matches!(
        GroupPolicy::verify(&image, &directory(LOCAL), 4, UID, small),
        Err(Error::Limit)
    ));
}
