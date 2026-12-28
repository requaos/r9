#![forbid(unsafe_code)]

use crypto::key::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{
    AuthorityKey, CertificateRef, Domain, Gid, IssuerId, KeyId, Principal, RootPin, Serial, Uid,
    directory,
};
use crypto::mac::{Blake3, blake3_hash};
use ds::idset64::IdSet64;
use r9_rbac::membership;
use r9_rbac::quota::{
    QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile, QuotaProfileId,
};
use r9_rbac::wire::{self, SectionLayout, SetRef};
use r9_rbac::{
    ClaimRecord, DecodedPolicy, LeaseHolder, LeaseMode, PermMask, PolicyTables, PrincipalRecord,
    ProjectionRecord, ProviderRecord, RbacError, ScopeMode, ScopeRecord, ScopeRuleEntry,
    SigningParams, UserScopeOverride, decode_and_verify, encode_signed_policy,
    lease_clients_to_revoke, stateless_cap_epoch_current,
};

const DOMAIN_NAME: &str = "canon.test";
const SEED: [u8; 32] = [0x5a; 32];
const KID: u16 = 0x0042;
const ISSUER_BYTES: [u8; 16] = [0x11; 16];
const SEQ: u64 = (1u64 << 32) + 4_294_967_301;
const DIRECTORY_SEQ: u64 = (1u64 << 53) + 9;
const WIDE: u64 = 9_007_199_254_740_993;
const IMPORT: u64 = 4_294_967_297;
const MAX: u64 = u64::MAX;
const ANON_ROLE: u16 = 0x0040;
const USERS: &[u8] = b"1:root::\n2:two::\n4294967295:guest::\n9007199254740993:wide::\n18446744073709551615:max::\ng64:dev:root:root\ng4294967297:import:root:root\n";
const USERS_PACKED: &[u8] = b"1:root::\n2:two::\n4294967295:guest::\n4294967301:packed::\n9007199254740993:wide::\n18446744073709551615:max::\ng64:dev:root:root\ng4294967297:import:root:root\n";
const USERS_ONLY_IMPORT: &[u8] = b"1:root::\n2:import::\n";

fn domain() -> Domain {
    Domain::from_name(DOMAIN_NAME)
}

fn foreign_domain_hash() -> [u8; 16] {
    crypto::mac::hash_auth_domain("foreign.test")
}

fn uid(n: u64) -> Uid {
    Uid::new(n).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn root() -> RootPin {
    RootPin {
        domain: domain(),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ISSUER_BYTES).unwrap(),
            kid: KeyId::new(KID).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn directory_for<'a>(pin: &RootPin, users: &'a [u8], seq: u64) -> VerifiedDirectory<'a> {
    directory_for_seed(pin, users, seq, &SEED)
}

fn directory_for_seed<'a>(
    pin: &RootPin,
    users: &'a [u8],
    seq: u64,
    seed: &[u8; 32],
) -> VerifiedDirectory<'a> {
    let sig = directory::sign(pin, seq, users, seed).unwrap();
    VerifiedDirectory::verify(&sig, users, pin, 1).unwrap()
}

fn directory() -> VerifiedDirectory<'static> {
    let root = root();
    let sig = directory::sign(&root, DIRECTORY_SEQ, USERS, &SEED).unwrap();
    VerifiedDirectory::verify(&sig, USERS, &root, 1).unwrap()
}

fn scope_hash(canon_path: &str) -> u64 {
    wire::scope_path_hash64(&domain().0, canon_path)
}

fn params(seq: u64) -> SigningParams {
    SigningParams {
        issuer_kid: KID,
        flags: 0,
        policy_seq: seq,
        issued_epoch: 5,
        min_valid_epoch: 2,
    }
}

fn binding(
    kind: QuotaBindingKind,
    scope_present: bool,
    scope_id: u16,
    provider_slot: u16,
    role_id: u16,
    principal_uid: u64,
    quota_id: u16,
) -> QuotaBinding {
    QuotaBinding {
        kind,
        scope_present,
        scope_id,
        provider_slot,
        role_id,
        principal_uid,
        quota_id: QuotaProfileId(quota_id),
    }
}

fn fixture_tables() -> PolicyTables {
    let domain_hash = domain().0;
    let mut_perm = PermMask::WALK
        .union(PermMask::READ)
        .union(PermMask::WRITE)
        .union(PermMask::STAT)
        .union(PermMask::LEASE_READ)
        .union(PermMask::LEASE_WRITE);
    let mut profiles = vec![
        QuotaProfile::unlimited(),
        QuotaProfile::default_anon(),
        QuotaProfile {
            sustained_bps: 1_000_000,
            burst_bytes: 1000,
            max_iops: 100,
            max_stateful_fids: 10,
            qos_class: 1,
            flags: 1,
        },
    ];
    profiles[2].flags |= 0x01;
    let mut bindings = vec![
        binding(QuotaBindingKind::RoleDefault, false, 0, 0, 3, 0, 2),
        binding(QuotaBindingKind::RoleDefault, false, 0, 0, 4, 0, 2),
        binding(QuotaBindingKind::ProviderCeiling, false, 0, 7, 0, 0, 0),
        binding(QuotaBindingKind::ScopeGuardrail, true, 1, 0, 0, 0, 2),
        binding(QuotaBindingKind::PrincipalOverride, false, 0, 0, 0, WIDE, 2),
        binding(QuotaBindingKind::RoleScopeQuota, true, 1, 0, 3, 0, 2),
        binding(QuotaBindingKind::ScopeDefault, true, 0, 0, 0, 0, 2),
    ];
    bindings.sort_by_key(QuotaBinding::selector_key);
    let mut claims = vec![
        ClaimRecord {
            provider_slot: 0,
            role_id: 5,
            gid: Gid(IMPORT),
            required: set(&[64]),
        },
        ClaimRecord {
            provider_slot: 7,
            role_id: 6,
            gid: Gid(MAX),
            required: set(&[]),
        },
    ];
    claims.sort_by_key(|c| (c.provider_slot, c.gid.0, c.role_id));
    let mut rules = vec![
        ScopeRuleEntry {
            scope_id: 0,
            role_id: 3,
            allow: mut_perm,
            guard_deny: PermMask::WRITE,
        },
        ScopeRuleEntry {
            scope_id: 0,
            role_id: 4,
            allow: PermMask::WALK.union(PermMask::READ),
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 0,
            role_id: 5,
            allow: PermMask::READ,
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 0,
            role_id: 6,
            allow: PermMask::READ,
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 0,
            role_id: ANON_ROLE,
            allow: PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE),
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 1,
            role_id: 3,
            allow: PermMask::WALK
                .union(PermMask::READ)
                .union(PermMask::WRITE)
                .union(PermMask::LEASE_READ),
            guard_deny: PermMask::WRITE,
        },
        ScopeRuleEntry {
            scope_id: 1,
            role_id: 4,
            allow: PermMask::WALK.union(PermMask::READ),
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 2,
            role_id: 3,
            allow: PermMask::WALK.union(PermMask::READ),
            guard_deny: PermMask::EMPTY,
        },
    ];
    rules.sort_by_key(|r| (r.scope_id, r.role_id));
    let mut principals = vec![
        PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid(1),
            mapped_uid: uid(1),
            projected_groups: set(&[0, 64, IMPORT, MAX]),
            active_roles: vec![5],
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid(WIDE),
            mapped_uid: uid(WIDE),
            projected_groups: set(&[0, 64, 8192, IMPORT, MAX]),
            active_roles: vec![3],
            overrides: vec![UserScopeOverride {
                scope_id: 1,
                allow: PermMask::WRITE,
                deny: PermMask::READ,
            }],
        },
        PrincipalRecord {
            provider_slot: 0,
            flags: 3,
            uid: uid(MAX),
            mapped_uid: uid(MAX),
            projected_groups: set(&[0, 64, IMPORT, MAX]),
            active_roles: vec![3],
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 7,
            flags: 1,
            uid: uid(WIDE),
            mapped_uid: uid(4_294_967_295),
            projected_groups: set(&[64, IMPORT, MAX]),
            active_roles: vec![4],
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 7,
            flags: 0,
            uid: uid(MAX),
            mapped_uid: uid(2),
            projected_groups: set(&[64, IMPORT]),
            active_roles: Vec::new(),
            overrides: Vec::new(),
        },
    ];
    principals.sort_by_key(|p| (p.provider_slot, p.uid.get()));
    let projections = vec![
        ProjectionRecord {
            provider_slot: 7,
            origin_gid: Gid(64),
            serving_gid: Gid(64),
        },
        ProjectionRecord {
            provider_slot: 7,
            origin_gid: Gid(MAX),
            serving_gid: Gid(IMPORT),
        },
    ];
    PolicyTables {
        domain_hash,
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
        anon_role: Some(ANON_ROLE),
        providers: vec![
            ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: set(&[0, 64, IMPORT, MAX]),
                allowed_perm_ceiling: mut_perm,
                default_roles: vec![3],
                max_crl_staleness_sec: 30,
            },
            ProviderRecord {
                provider_slot: 7,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: foreign_domain_hash(),
                group_ceiling: set(&[64, IMPORT]),
                allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ),
                default_roles: vec![4],
                max_crl_staleness_sec: 60,
            },
        ],
        claims,
        scopes: vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: scope_hash("/"),
                scope_mode: ScopeMode::PosixGroupSet,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 1,
                parent_scope_id: 0,
                canon_path: "/svc".to_string(),
                path_hash64: scope_hash("/svc"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 2,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 0,
                canon_path: "svc://host/data".to_string(),
                path_hash64: scope_hash("svc://host/data"),
                scope_mode: ScopeMode::IntersectPosix9P,
                stateless_epoch: 3,
                flags: 0,
            },
        ],
        scope_role_rules: rules,
        principals,
        projections,
        quota: QuotaPolicy { profiles, bindings },
    }
}

fn encode_with(
    tables: &PolicyTables,
    pin: &RootPin,
    users: &[u8],
    dir_seq: u64,
    params: &SigningParams,
) -> Result<Vec<u8>, r9_rbac::SerializeError> {
    let sig = directory::sign(pin, dir_seq, users, &SEED).map_err(|_| r9_rbac::SerializeError::InvalidDirectory)?;
    let dir = VerifiedDirectory::verify(&sig, users, pin, 1)
        .map_err(|_| r9_rbac::SerializeError::InvalidDirectory)?;
    encode_signed_policy(&DalekEd25519, &SEED, tables, &dir, params)
}

fn fixture_image() -> Vec<u8> {
    let tables = fixture_tables();
    let dir = directory();
    encode_signed_policy(&DalekEd25519, &SEED, &tables, &dir, &params(SEQ)).unwrap()
}

fn decode(image: &[u8]) -> Result<DecodedPolicy, RbacError> {
    decode_and_verify(
        &DalekEd25519,
        image,
        &domain().0,
        SEQ,
        5,
        &root(),
        &directory(),
    )
}

fn decode_at(image: &[u8], min_seq: u64, epoch: u16) -> Result<DecodedPolicy, RbacError> {
    decode_and_verify(&DalekEd25519, image, &domain().0, min_seq, epoch, &root(), &directory())
}

fn layout(image: &[u8]) -> SectionLayout {
    let count = |offset: usize| u32::from_le_bytes(image[offset..offset + 4].try_into().unwrap());
    wire::section_layout(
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
}

fn resign(image: &mut [u8]) {
    let digest = r9_rbac::body_digest(&image[208..]);
    image[112..144].copy_from_slice(&digest);
    let sig = DalekEd25519.sign(&SEED, r9_rbac::RBAC_SIG_DOMAIN, &image[..144]);
    image[144..208].copy_from_slice(&sig);
}

#[test]
fn canonical_header_sections_directory_and_deterministic_vector() {
    let image = fixture_image();
    assert_eq!(image.len(), 1681);
    assert_eq!(
        blake3_hash(&image),
        [
            0x16, 0xd9, 0xf6, 0x1a, 0x2c, 0xf8, 0x10, 0x5d, 0x80, 0xb4, 0x8f, 0x71, 0xe1, 0x27,
            0xf3, 0xcb, 0xe3, 0x5d, 0x5e, 0x29, 0x29, 0x03, 0xb6, 0x59, 0xdb, 0x09, 0xf6, 0xf9,
            0xb2, 0x87, 0x34, 0x74,
        ]
    );
    assert_eq!(&image[0..8], b"R9RBAC\0\0");
    assert_eq!(&image[8..10], &[0, 0]);
    let layout = layout(&image);
    assert_eq!(layout.providers.start, 208);
    assert_eq!(layout.claims.start, 208 + 2 * 48);
    assert_eq!(layout.scopes.start, layout.claims.start + 2 * 24);
    assert_eq!(layout.rules.start, layout.scopes.start + 3 * 24);
    assert_eq!(layout.principals.start, layout.rules.start + 8 * 8);
    assert_eq!(layout.quota_profiles.start, layout.principals.start + 5 * 40);
    assert_eq!(layout.quota_bindings.start, layout.quota_profiles.start + 3 * 24);
    assert_eq!(layout.projections.start, layout.quota_bindings.start + 7 * 24);
    assert_eq!(layout.arena.start, layout.projections.start + 2 * 18);
    assert_eq!(layout.end, image.len());
    assert_eq!(layout.arena.len() as u32, u32::from_le_bytes(image[80..84].try_into().unwrap()));
    assert_eq!(
        r9_rbac::body_digest(&image[208..]).as_slice(),
        &image[112..144]
    );
    assert!(DalekEd25519.verify_strict(
        &root().key.ed25519_pub,
        wire::SIG_LABEL,
        &image[..144],
        image[144..208].try_into().unwrap(),
    ));
    assert_eq!(&image[layout.arena.start..layout.arena.start + 8], b"R9GROUP\0");

    let policy = decode(&image).unwrap();
    assert_eq!(policy.header.issuer_kid, KID);
    assert_eq!(policy.header.flags, 0);
    assert_eq!(policy.header.policy_seq, SEQ);
    assert_eq!(policy.header.issued_epoch, 5);
    assert_eq!(policy.header.min_valid_epoch, 2);
    assert_eq!(policy.header.anon_perm_ceiling, PermMask::WALK.union(PermMask::READ));
    assert_eq!(policy.header.anon_flags, wire::ANON_FLAG_HAS_ROLE);
    assert_eq!(policy.header.anon_role_id, Some(ANON_ROLE));
    assert!(policy.header.anon_has_role());
    assert_eq!(policy.header.domain_hash, domain().0);
    assert_eq!(policy.header.issuer_id, root().key.issuer_id);
    assert_eq!(policy.header.provider_count, 2);
    assert_eq!(policy.header.claim_count, 2);
    assert_eq!(policy.header.scope_count, 3);
    assert_eq!(policy.header.rule_count, 8);
    assert_eq!(policy.header.principal_count, 5);
    assert_eq!(policy.header.projection_count, 2);
    assert_eq!(policy.header.quota_profile_count, 3);
    assert_eq!(policy.header.quota_binding_count, 7);
    assert_eq!(policy.directory.sequence, DIRECTORY_SEQ);
    assert_eq!(policy.directory.digest, blake3_hash(USERS));
    assert_eq!(policy.directory.user_labels, vec!["root", "wide", "max", "guest", "two"]);
    assert_eq!(
        policy.directory.group_labels,
        vec![
            (Gid(64), "dev".to_string()),
            (Gid(IMPORT), "import".to_string())
        ]
    );
    assert_eq!(policy.directory.block_len, 107);
    assert_eq!(policy.group_id(domain(), "import"), Some(Gid(IMPORT)));
    assert_eq!(policy.group_id(domain(), "dev"), Some(Gid(64)));
    assert_eq!(policy.group_id(domain(), "two"), None);
    assert_eq_text(policy.user_name(uid(1)), Some("root"));
    assert_eq!(policy.user_name(uid(WIDE)), Some("wide"));
    assert_eq!(policy.user_name(uid(2)), Some("two"));
    assert_eq!(policy.quota, fixture_tables().quota);
    assert_eq!(policy.scopes[0].scope_mode, ScopeMode::PosixGroupSet);
    assert_eq!(policy.scopes[1].scope_mode, ScopeMode::ExplicitAcl);
    assert_eq!(policy.scopes[2].scope_mode, ScopeMode::IntersectPosix9P);
    assert_eq!(policy.scopes[2].canon_path, "svc://host/data");

    assert!(matches!(decode_at(&image, SEQ + 1, 5), Err(RbacError::StalePolicySequence)));
    assert!(matches!(decode_at(&image, SEQ, 4), Err(RbacError::StalePolicyEpoch)));
    assert!(matches!(
        decode_at(&image, SEQ - 1, 5).map(|_| ()),
        Ok(())
    ));

    let mut reversed = fixture_tables();
    reversed.providers.reverse();
    reversed.claims.reverse();
    reversed.scopes.reverse();
    reversed.scope_role_rules.reverse();
    reversed.principals.reverse();
    reversed.projections.reverse();
    reversed.quota.bindings.reverse();
    let dir = directory();
    let image2 = encode_signed_policy(&DalekEd25519, &SEED, &reversed, &dir, &params(SEQ)).unwrap();
    assert_eq!(image, image2);
}

fn assert_eq_text(actual: Option<&str>, expected: Option<&str>) {
    assert_eq!(actual, expected);
}

#[test]
fn rejects_old_magics_layouts_labels_and_directory_prefix() {
    let base = fixture_image();
    let layout = layout(&base);

    for magic in [b"R9RBAC01", b"R9RBAC02"] {
        let mut bytes = base.clone();
        bytes[..8].copy_from_slice(magic);
        assert!(matches!(decode(&bytes), Err(RbacError::BadMagicOrVersion)));
    }
    let old_v1 = {
        let mut bytes = vec![0u8; 240];
        bytes[..8].copy_from_slice(b"R9RBAC01");
        bytes[8..10].copy_from_slice(&1u16.to_le_bytes());
        bytes
    };
    assert!(matches!(decode(&old_v1), Err(RbacError::BadMagicOrVersion)));
    let old_quota = {
        let mut bytes = vec![0u8; 240];
        bytes[..8].copy_from_slice(b"R9RBAC02");
        bytes[8..10].copy_from_slice(&2u16.to_le_bytes());
        bytes[160..168].copy_from_slice(b"R9QE0001");
        bytes
    };
    assert!(matches!(decode(&old_quota), Err(RbacError::BadMagicOrVersion)));
    let old_membership = {
        let mut bytes = vec![0u8; 280];
        bytes[..8].copy_from_slice(b"R9RBAC02");
        bytes[8..10].copy_from_slice(&2u16.to_le_bytes());
        bytes[192..200].copy_from_slice(b"R9GROUP1");
        bytes
    };
    assert!(matches!(decode(&old_membership), Err(RbacError::BadMagicOrVersion)));

    let mut bytes = base.clone();
    bytes[..8].copy_from_slice(b"R9RBAC02");
    bytes[8..10].copy_from_slice(&2u16.to_le_bytes());
    assert!(matches!(decode(&bytes), Err(RbacError::BadMagicOrVersion)));
    bytes[..8].copy_from_slice(b"R9RBAC01");
    bytes[8..10].copy_from_slice(&1u16.to_le_bytes());
    assert!(matches!(decode(&bytes), Err(RbacError::BadMagicOrVersion)));

    for version in [1u16, 2] {
        let mut bytes = base.clone();
        bytes[8..10].copy_from_slice(&version.to_le_bytes());
        resign(&mut bytes);
        assert!(matches!(decode(&bytes), Err(RbacError::BadMagicOrVersion)));
    }

    for label in [&b"r9 rbac hdr sig"[..], &b"r9 rbac hdr sig v2\0"[..]] {
        let mut bytes = base.clone();
        let digest = r9_rbac::body_digest(&bytes[208..]);
        bytes[112..144].copy_from_slice(&digest);
        let sig = DalekEd25519.sign(&SEED, label, &bytes[..144]);
        bytes[144..208].copy_from_slice(&sig);
        assert!(matches!(decode(&bytes), Err(RbacError::InvalidSignature)));
    }

    for digest in [
        {
            let mut h = Blake3::new();
            h.update(b"r9 rbac body v1");
            h.update(&base[208..]);
            h.finalize()
        },
        blake3_hash(&base[208..]),
    ] {
        let mut bytes = base.clone();
        bytes[112..144].copy_from_slice(&digest);
        let sig = DalekEd25519.sign(&SEED, r9_rbac::RBAC_SIG_DOMAIN, &bytes[..144]);
        bytes[144..208].copy_from_slice(&sig);
        assert!(matches!(decode(&bytes), Err(RbacError::BodyDigestMismatch)));
    }

    let old_hash = old_scope_hash(&domain().0, "/svc");
    let mut bytes = base.clone();
    bytes[layout.scopes.start + 24..layout.scopes.start + 32].copy_from_slice(&old_hash.to_le_bytes());
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidRecord)));

    let mut bytes = base.clone();
    bytes[layout.arena.start..layout.arena.start + 8].copy_from_slice(b"R9GROUP1");
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    let mut bytes = base.clone();
    bytes[layout.arena.start..layout.arena.start + 8].copy_from_slice(&[0; 8]);
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    let mut bytes = base.clone();
    bytes[layout.quota_profiles.start..layout.quota_profiles.start + 8].copy_from_slice(b"R9QE0001");
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidQuotaRecord)));

    let mut bytes = base.clone();
    bytes[layout.arena.start + 56..layout.arena.start + 56 + 8].copy_from_slice(&0u64.to_le_bytes());
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    let mut bytes = base.clone();
    bytes[layout.arena.start + 24..layout.arena.start + 56].copy_from_slice(&[0; 32]);
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));
}

fn old_scope_hash(domain_hash: &[u8; 16], canon_path: &str) -> u64 {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(domain_hash);
    key[16..32].copy_from_slice(b"r9 rbac scope v1");
    let mut hasher = Blake3::new_keyed(&key);
    hasher.update(b"r9 scope tpht");
    hasher.update(canon_path.as_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

#[test]
fn rejects_old_narrow_mask_records_and_role_sentinels() {
    let base = fixture_image();
    let policy = decode(&base).unwrap();
    let layout = layout(&base);

    // Old 64-bit provider mask bytes now interpret as a SetRef.
    let mut bytes = base.clone();
    bytes[layout.providers.start + 20..layout.providers.start + 28]
        .copy_from_slice(&0x1u64.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    bytes[layout.providers.start + 20..layout.providers.start + 28]
        .copy_from_slice(&u64::MAX.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Old principal projected mask bytes likewise interpret as a SetRef.
    let mut bytes = base.clone();
    bytes[layout.principals.start + 20..layout.principals.start + 28]
        .copy_from_slice(&0x1u64.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Old claim layout has role at 2..4, bit index at 2, required_mask at 8..16
    // and no required SetRef at 16..24. A zero-length SetRef is rejected.
    let claim_start = layout.claims.start;
    let mut bytes = base.clone();
    bytes[claim_start + 16..claim_start + 24].copy_from_slice(&0u64.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // 0xFFFF role IDs remain invalid in every role position.
    let mut tables = fixture_tables();
    tables.providers[0].default_roles = vec![0xFFFF];
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.claims[0].role_id = 0xFFFF;
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.principals[0].active_roles = vec![0xFFFF];
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.quota.bindings[0].role_id = 0xFFFF;
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.anon_role = Some(0xFFFF);
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());

    // Anonymous role may not appear in provider defaults, claims, principal
    // roles, or quota role bindings.
    let mut tables = fixture_tables();
    tables.providers[0].default_roles = vec![ANON_ROLE];
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.claims[0].role_id = ANON_ROLE;
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.principals[0].active_roles = vec![ANON_ROLE];
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());
    let mut tables = fixture_tables();
    tables.quota.bindings[0].role_id = ANON_ROLE;
    assert!(encode_with(&tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).is_err());

    // Header anonymous role sentinel without the explicit flag.
    let mut bytes = base.clone();
    bytes[84..86].copy_from_slice(&0xFFFFu16.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    bytes[30..32].copy_from_slice(&0u16.to_le_bytes());
    bytes[84..86].copy_from_slice(&ANON_ROLE.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Packed `(slot << 32) | uid` collision no longer aliases: canonical tuple
    // ordering accepts (0, 2^32+5) and (1, 5) as distinct rows.
    let mut tables = fixture_tables();
    tables.principals = vec![
        PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid((1u64 << 32) + 5),
            mapped_uid: uid((1u64 << 32) + 5),
            projected_groups: set(&[0, 64]),
            active_roles: vec![3],
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 7,
            flags: 0,
            uid: uid(5),
            mapped_uid: uid(2),
            projected_groups: set(&[64]),
            active_roles: Vec::new(),
            overrides: Vec::new(),
        },
    ];
    tables.claims.clear();
    tables.scope_role_rules.retain(|r| r.role_id != 5 && r.role_id != 6 && r.role_id != 4);
    tables.quota.bindings.retain(|b| b.kind != QuotaBindingKind::PrincipalOverride);
    let image = encode_with(&tables, &root(), USERS_PACKED, 1, &params(1)).unwrap();
    let packed_dir = directory_for(&root(), USERS_PACKED, 1);
    let decoded = decode_and_verify(
        &DalekEd25519,
        &image,
        &domain().0,
        1,
        5,
        &root(),
        &packed_dir,
    )
    .unwrap();
    assert_eq!(decoded.principals.len(), 2);
    assert_eq!(decoded.principals[0].uid.get(), (1u64 << 32) + 5);
    assert_eq!(decoded.principals[1].uid.get(), 5);
    let _ = policy;
    let _ = SetRef::ZERO;
}

#[test]
fn directory_binding_relabel_mapping_and_import_rejections() {
    let base = fixture_image();
    let layout = layout(&base);
    let arena = layout.arena.start;

    // User label swap (same-length "max" and "two").
    let max_off = arena + 56 + 5 + 5;
    let two_off = arena + 56 + 5 + 5 + 4 + 6;
    let mut bytes = base.clone();
    bytes[max_off..max_off + 3].copy_from_slice(b"two");
    bytes[two_off..two_off + 3].copy_from_slice(b"max");
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    // Missing/truncated user label.
    let mut bytes = base.clone();
    bytes[arena + 56] = 0;
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    // Extra length / malformed user label.
    let mut bytes = base.clone();
    bytes[arena + 56] = 5;
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Relabeled group (same length).
    let import_off = arena + 56 + 24 + 12 + 9;
    let mut bytes = base.clone();
    bytes[import_off..import_off + 6].copy_from_slice(b"imporx");
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    // Reordered/duplicated group labels.
    let mut bytes = base.clone();
    bytes[arena + 56 + 24..arena + 56 + 32].copy_from_slice(&IMPORT.to_le_bytes());
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    // Principal mapped_uid absent from directory.
    let foreign_principal = layout.principals.start + 3 * 40;
    let mut bytes = base.clone();
    bytes[foreign_principal + 12..foreign_principal + 20].copy_from_slice(&9u64.to_le_bytes());
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidDirectory)));

    // Duplicate mapped_uid / foreign mapped_uid equals slot-0 uid.
    let mut bytes = base.clone();
    bytes[foreign_principal + 12..foreign_principal + 20].copy_from_slice(&WIDE.to_le_bytes());
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::Collision)));

    // Wrong pin identity: kid/issuer mismatch and wrong signature key.
    let wrong_pin = RootPin {
        domain: domain(),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x22; 16]).unwrap(),
            kid: KeyId::new(KID + 1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    };
    let wrong_dir = directory_for(&wrong_pin, USERS, DIRECTORY_SEQ);
    assert!(matches!(
        decode_and_verify(&DalekEd25519, &base, &domain().0, SEQ, 5, &wrong_pin, &wrong_dir),
        Err(RbacError::IssuerMismatch)
    ));
    let wrong_key_pin = RootPin {
        domain: domain(),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ISSUER_BYTES).unwrap(),
            kid: KeyId::new(KID).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[0x5b; 32]),
        },
    };
    let wrong_key_dir =
        directory_for_seed(&wrong_key_pin, USERS, DIRECTORY_SEQ, &[0x5b; 32]);
    assert!(matches!(
        decode_and_verify(
            &DalekEd25519,
            &base,
            &domain().0,
            SEQ,
            5,
            &wrong_key_pin,
            &wrong_key_dir
        ),
        Err(RbacError::InvalidSignature)
    ));
    assert!(matches!(
        decode_and_verify(&DalekEd25519, &base, &[0u8; 16], SEQ, 5, &root(), &directory()),
        Err(RbacError::DomainHashMismatch)
    ));

    // Wrong directory snapshot sequence and body digest.
    let other_dir = directory_for(&root(), USERS, DIRECTORY_SEQ + 1);
    assert!(matches!(
        decode_and_verify(&DalekEd25519, &base, &domain().0, SEQ, 5, &root(), &other_dir),
        Err(RbacError::InvalidDirectory)
    ));
    let other_users = b"1:root::\n2:two::\n4294967295:guest::\n9007199254740993:wide::\n18446744073709551615:max::\ng64:dev:root:root\ng4294967297:import:root:root\n5:extra::\n";
    let other_dir = directory_for(&root(), other_users, DIRECTORY_SEQ);
    assert!(matches!(
        decode_and_verify(&DalekEd25519, &base, &domain().0, SEQ, 5, &root(), &other_dir),
        Err(RbacError::InvalidDirectory)
    ));

    // Import resolves through the verified serving group row only.
    let dir = directory();
    assert_eq!(membership::resolve_group_token(&dir, "import").unwrap(), Gid(IMPORT));
    assert_eq!(membership::resolve_group_token(&dir, "4294967297").unwrap(), Gid(IMPORT));
    assert_eq!(membership::resolve_group_token(&dir, "dev").unwrap(), Gid(64));
    let only_users_pin = root();
    let only_users_dir = directory_for(&only_users_pin, USERS_ONLY_IMPORT, 1);
    assert!(membership::resolve_group_token(&only_users_dir, "import").is_err());
}

#[test]
fn budgets_and_canonical_record_checks() {
    let base = fixture_image();
    let layout = layout(&base);
    let arena = layout.arena.start;

    // Zero-length SetRef, pointer inside directory prefix, truncated/oversized
    // SetRef, and noncanonical set frame.
    let mut bytes = base.clone();
    bytes[layout.providers.start + 24..layout.providers.start + 28].copy_from_slice(&0u32.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    bytes[layout.providers.start + 20..layout.providers.start + 24].copy_from_slice(&0u32.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let ceiling_ref = SetRef::from_bytes(
        base[layout.providers.start + 20..layout.providers.start + 28].try_into().unwrap(),
    );
    let mut bytes = base.clone();
    bytes[layout.providers.start + 24..layout.providers.start + 28]
        .copy_from_slice(&(ceiling_ref.length - 1).to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let set_offset = arena + ceiling_ref.offset as usize;
    assert_eq!(&bytes[set_offset..set_offset + 8], b"R9IDSET\0");
    let mut bytes = base.clone();
    bytes[set_offset..set_offset + 8].copy_from_slice(b"R9IDSET1");
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    bytes[set_offset + 8..set_offset + 16].copy_from_slice(&999u64.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Image > 1 MiB and arena > 768 KiB.
    let oversized = vec![0u8; wire::MAX_IMAGE_BYTES + 1];
    assert!(matches!(decode(&oversized), Err(RbacError::Limit)));
    let mut arena_header = vec![0u8; 208];
    arena_header[..8].copy_from_slice(wire::MAGIC);
    arena_header[10..12].copy_from_slice(&KID.to_le_bytes());
    arena_header[16..24].copy_from_slice(&SEQ.to_le_bytes());
    arena_header[24..26].copy_from_slice(&5u16.to_le_bytes());
    arena_header[26..28].copy_from_slice(&2u16.to_le_bytes());
    arena_header[32..48].copy_from_slice(&domain().0);
    arena_header[80..84].copy_from_slice(&(wire::MAX_ARENA_BYTES as u32 + 1).to_le_bytes());
    arena_header[88..104].copy_from_slice(&ISSUER_BYTES);
    let mut over_arena = arena_header;
    over_arena.resize(208 + wire::MAX_ARENA_BYTES + 1, 0);
    let digest = r9_rbac::body_digest(&over_arena[208..]);
    over_arena[112..144].copy_from_slice(&digest);
    let sig = DalekEd25519.sign(&SEED, wire::SIG_LABEL, &over_arena[..144]);
    over_arena[144..208].copy_from_slice(&sig);
    assert!(matches!(decode(&over_arena), Err(RbacError::Limit)));

    // Unsorted/duplicate tables.
    let mut bytes = base.clone();
    let provider0 = bytes[layout.providers.start..layout.providers.start + 48].to_vec();
    let provider1 = bytes[layout.providers.start + 48..layout.providers.start + 96].to_vec();
    bytes[layout.providers.start..layout.providers.start + 48].copy_from_slice(&provider1);
    bytes[layout.providers.start + 48..layout.providers.start + 96].copy_from_slice(&provider0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    let claim0 = bytes[layout.claims.start..layout.claims.start + 24].to_vec();
    let claim1 = bytes[layout.claims.start + 24..layout.claims.start + 48].to_vec();
    bytes[layout.claims.start..layout.claims.start + 24].copy_from_slice(&claim1);
    bytes[layout.claims.start + 24..layout.claims.start + 48].copy_from_slice(&claim0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    let scope0 = bytes[layout.scopes.start..layout.scopes.start + 24].to_vec();
    bytes[layout.scopes.start + 24..layout.scopes.start + 48].copy_from_slice(&scope0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    let rule0 = bytes[layout.rules.start..layout.rules.start + 8].to_vec();
    let rule1 = bytes[layout.rules.start + 8..layout.rules.start + 16].to_vec();
    bytes[layout.rules.start..layout.rules.start + 8].copy_from_slice(&rule1);
    bytes[layout.rules.start + 8..layout.rules.start + 16].copy_from_slice(&rule0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    let p0 = bytes[layout.principals.start..layout.principals.start + 40].to_vec();
    let p1 = bytes[layout.principals.start + 40..layout.principals.start + 80].to_vec();
    bytes[layout.principals.start..layout.principals.start + 40].copy_from_slice(&p1);
    bytes[layout.principals.start + 40..layout.principals.start + 80].copy_from_slice(&p0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    let mut bytes = base.clone();
    let proj0 = bytes[layout.projections.start..layout.projections.start + 18].to_vec();
    let proj1 = bytes[layout.projections.start + 18..layout.projections.start + 36].to_vec();
    bytes[layout.projections.start..layout.projections.start + 18].copy_from_slice(&proj1);
    bytes[layout.projections.start + 18..layout.projections.start + 36].copy_from_slice(&proj0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Quota profile 0/1 mutation, duplicate user profile and unsorted bindings.
    let profile_off = layout.quota_profiles.start;
    let mut bytes = base.clone();
    bytes[profile_off + 1 + 18] = 3;
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidQuotaRecord)));
    let mut bytes = base.clone();
    bytes[profile_off + 24 + 1 + 18] = 0;
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidQuotaRecord)));
    let mut bytes = base.clone();
    bytes.copy_within(profile_off + 48..profile_off + 72, profile_off + 24);
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::InvalidQuotaRecord)));

    let bindings = layout.quota_bindings.start;
    let mut bytes = base.clone();
    let b0 = bytes[bindings..bindings + 24].to_vec();
    let b1 = bytes[bindings + 24..bindings + 48].to_vec();
    bytes[bindings..bindings + 24].copy_from_slice(&b1);
    bytes[bindings + 24..bindings + 48].copy_from_slice(&b0);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    bytes.copy_within(bindings..bindings + 24, bindings + 24);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Unsupported scope mode, self-parent/cycle, unnormalized path, bad scope hash.
    let mut bytes = base.clone();
    bytes[layout.scopes.start + 24 + 12] = 3;
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    bytes[layout.scopes.start + 24 + 8..layout.scopes.start + 24 + 10]
        .copy_from_slice(&1u16.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    bytes[layout.scopes.start + 48 + 8..layout.scopes.start + 48 + 10]
        .copy_from_slice(&2u16.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    // Find "/svc" bytes in the arena after the directory block.
    let pos = bytes[arena + 107..]
        .windows(4)
        .position(|w| w == b"/svc")
        .unwrap()
        + arena
        + 107;
    bytes[pos] = b's';
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());
    let mut bytes = base.clone();
    bytes[layout.scopes.start + 24..layout.scopes.start + 32]
        .copy_from_slice(&0xdeadbeefu64.to_le_bytes());
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Principal override absent from PrincipalTable.
    let mut bytes = base.clone();
    let mut found = false;
    for i in 0..7 {
        let off = bindings + i * 24;
        if bytes[off] == QuotaBindingKind::PrincipalOverride as u8 {
            bytes[off + 8..off + 16].copy_from_slice(&9999u64.to_le_bytes());
            found = true;
            break;
        }
    }
    assert!(found);
    resign(&mut bytes);
    assert!(decode(&bytes).is_err());

    // Reserved bits/zeros across header, records and arena fields.
    for (offset, value) in [
        (12usize, 1u8),
        (30, 2),
        (86, 1),
        (104, 1),
        (layout.providers.start + 40, 1),
        (layout.providers.start + 29, 0x20),
        (layout.claims.start + 4, 1),
        (layout.scopes.start + 13, 1),
        (layout.scopes.start + 22, 1),
        (layout.rules.start + 5, 0x20),
        (layout.principals.start + 2, 0x04),
        (profile_off + 20, 1),
        (bindings + 18, 1),
    ] {
        let mut bytes = base.clone();
        bytes[offset] = value;
        resign(&mut bytes);
        assert!(decode(&bytes).is_err(), "offset {offset}");
    }

    // Trailing bytes with valid signature are rejected by exact EOF layout.
    let mut bytes = base.clone();
    bytes.push(0);
    resign(&mut bytes);
    assert!(matches!(decode(&bytes), Err(RbacError::SectionOutOfBounds)));
}

#[test]
fn cumulative_set_budget_boundary_and_referenced_budget() {
    // Claims + provider ceiling share one canonical empty set frame. Each use
    // is charged to the cumulative set budget even when the frame is shared.
    let exact = build_empty_claim_image(32767);
    let decoded = decode_raw_image(&exact).unwrap();
    assert_eq!(decoded.claims.len(), 32767);
    let over = build_empty_claim_image(32768);
    assert!(matches!(decode_raw_image(&over), Err(RbacError::Set(_)) | Err(RbacError::Limit)));

    // Repeated 65535-role slices across providers exceed 2 MiB referenced even
    // though the arena stores the slice once and image size is small.
    let referenced_over = build_referenced_over_image();
    assert!(matches!(decode_raw_image(&referenced_over), Err(RbacError::Limit)));
}

fn empty_directory() -> VerifiedDirectory<'static> {
    let root = root();
    let sig = directory::sign(&root, DIRECTORY_SEQ, b"", &SEED).unwrap();
    VerifiedDirectory::verify(&sig, b"", &root, 1).unwrap()
}

fn decode_raw_image(image: &[u8]) -> Result<DecodedPolicy, RbacError> {
    decode_and_verify(
        &DalekEd25519,
        image,
        &domain().0,
        1,
        5,
        &root(),
        &empty_directory(),
    )
}

fn finish_raw_image(
    mut raw: Vec<u8>,
    policy_seq: u64,
    provider_count: u32,
    claim_count: u32,
    scope_count: u32,
    rule_count: u32,
    principal_count: u32,
    projection_count: u32,
    quota_profile_count: u32,
    quota_binding_count: u32,
    arena_byte_len: u32,
) -> Vec<u8> {
    raw[..8].copy_from_slice(wire::MAGIC);
    raw[10..12].copy_from_slice(&KID.to_le_bytes());
    raw[16..24].copy_from_slice(&policy_seq.to_le_bytes());
    raw[24..26].copy_from_slice(&5u16.to_le_bytes());
    raw[26..28].copy_from_slice(&2u16.to_le_bytes());
    raw[32..48].copy_from_slice(&domain().0);
    raw[48..52].copy_from_slice(&provider_count.to_le_bytes());
    raw[52..56].copy_from_slice(&claim_count.to_le_bytes());
    raw[56..60].copy_from_slice(&scope_count.to_le_bytes());
    raw[60..64].copy_from_slice(&rule_count.to_le_bytes());
    raw[64..68].copy_from_slice(&principal_count.to_le_bytes());
    raw[68..72].copy_from_slice(&projection_count.to_le_bytes());
    raw[72..76].copy_from_slice(&quota_profile_count.to_le_bytes());
    raw[76..80].copy_from_slice(&quota_binding_count.to_le_bytes());
    raw[80..84].copy_from_slice(&arena_byte_len.to_le_bytes());
    raw[88..104].copy_from_slice(&ISSUER_BYTES);
    let digest = r9_rbac::body_digest(&raw[208..]);
    raw[112..144].copy_from_slice(&digest);
    let sig = DalekEd25519.sign(&SEED, wire::SIG_LABEL, &raw[..144]);
    raw[144..208].copy_from_slice(&sig);
    raw
}

fn empty_directory_prefix(arena: &mut Vec<u8>) {
    let mut prefix = [0u8; 56];
    prefix[..8].copy_from_slice(wire::DIRECTORY_MAGIC);
    prefix[16..24].copy_from_slice(&DIRECTORY_SEQ.to_le_bytes());
    prefix[24..56].copy_from_slice(&blake3_hash(b""));
    arena.extend_from_slice(&prefix);
}

fn build_empty_claim_image(claim_count: u32) -> Vec<u8> {
    let empty = IdSet64::new();
    let mut arena = Vec::new();
    empty_directory_prefix(&mut arena);
    let set_offset = arena.len() as u32;
    let mut frame = vec![0u8; empty.encoded_len().unwrap()];
    empty.encode_into(&mut frame).unwrap();
    arena.extend_from_slice(&frame);
    let set_ref = SetRef::new(set_offset, frame.len() as u32);
    let path_offset = arena.len() as u32;
    arena.push(b'/');
    let arena_len = arena.len() as u32;
    let layout =
        wire::section_layout(1, claim_count, 1, 0, 0, 0, 2, 0, arena_len).unwrap();
    let mut raw = vec![0u8; layout.end];
    let provider = &mut raw[layout.providers.start..layout.providers.start + 48];
    provider[2] = 1;
    provider[3] = 1;
    provider[4..20].copy_from_slice(&domain().0);
    provider[20..28].copy_from_slice(&set_ref.to_bytes());
    for index in 0..claim_count as usize {
        let start = layout.claims.start + index * 24;
        let claim = &mut raw[start..start + 24];
        claim[2..4].copy_from_slice(&1u16.to_le_bytes());
        claim[8..16].copy_from_slice(&(index as u64).to_le_bytes());
        claim[16..24].copy_from_slice(&set_ref.to_bytes());
    }
    let scope = &mut raw[layout.scopes.start..layout.scopes.start + 24];
    scope[0..8].copy_from_slice(&scope_hash("/").to_le_bytes());
    scope[14..16].copy_from_slice(&1u16.to_le_bytes());
    scope[16..20].copy_from_slice(&path_offset.to_le_bytes());
    scope[20..22].copy_from_slice(&1u16.to_le_bytes());
    raw[layout.quota_profiles.start..layout.quota_profiles.start + 24]
        .copy_from_slice(&QuotaProfile::unlimited().encode_le());
    raw[layout.quota_profiles.start + 24..layout.quota_profiles.start + 48]
        .copy_from_slice(&QuotaProfile::default_anon().encode_le());
    raw[layout.arena.clone()].copy_from_slice(&arena);
    finish_raw_image(raw, 1, 1, claim_count, 1, 0, 0, 0, 2, 0, arena_len)
}

fn build_referenced_over_image() -> Vec<u8> {
    let mut arena = Vec::new();
    empty_directory_prefix(&mut arena);
    let roles_offset = arena.len() as u32;
    for role in 0..=0xFFFEu16 {
        arena.extend_from_slice(&role.to_le_bytes());
    }
    let empty = IdSet64::new();
    let set_offset = arena.len() as u32;
    let mut frame = vec![0u8; empty.encoded_len().unwrap()];
    empty.encode_into(&mut frame).unwrap();
    arena.extend_from_slice(&frame);
    let set_ref = SetRef::new(set_offset, frame.len() as u32);
    let path_offset = arena.len() as u32;
    arena.push(b'/');
    let arena_len = arena.len() as u32;
    let layout =
        wire::section_layout(17, 0, 1, 0, 0, 0, 2, 0, arena_len).unwrap();
    let mut raw = vec![0u8; layout.end];
    for index in 0..17usize {
        let start = layout.providers.start + index * 48;
        let provider = &mut raw[start..start + 48];
        provider[0..2].copy_from_slice(&(index as u16).to_le_bytes());
        provider[2] = 1;
        provider[3] = 1;
        if index == 0 {
            provider[4..20].copy_from_slice(&domain().0);
        } else {
            let mut origin = [0u8; 16];
            origin[0] = index as u8;
            origin[1] = 0xC7;
            origin[15] = (index as u8).wrapping_mul(7);
            assert_ne!(origin, domain().0);
            provider[4..20].copy_from_slice(&origin);
        }
        provider[20..28].copy_from_slice(&set_ref.to_bytes());
        provider[30..32].copy_from_slice(&u16::MAX.to_le_bytes());
        provider[32..36].copy_from_slice(&roles_offset.to_le_bytes());
    }
    let scope = &mut raw[layout.scopes.start..layout.scopes.start + 24];
    scope[0..8].copy_from_slice(&scope_hash("/").to_le_bytes());
    scope[14..16].copy_from_slice(&1u16.to_le_bytes());
    scope[16..20].copy_from_slice(&path_offset.to_le_bytes());
    scope[20..22].copy_from_slice(&1u16.to_le_bytes());
    raw[layout.quota_profiles.start..layout.quota_profiles.start + 24]
        .copy_from_slice(&QuotaProfile::unlimited().encode_le());
    raw[layout.quota_profiles.start + 24..layout.quota_profiles.start + 48]
        .copy_from_slice(&QuotaProfile::default_anon().encode_le());
    raw[layout.arena.clone()].copy_from_slice(&arena);
    finish_raw_image(raw, 1, 17, 0, 1, 0, 0, 0, 2, 0, arena_len)
}

#[test]
fn evaluator_semantics_roles_claims_overrides_ceiling_anonymous_stateless_and_leases() {
    let base = fixture_image();
    let policy = decode(&base).unwrap();

    let local = policy
        .resolve_principal(0, uid(WIDE), &set(&[64, IMPORT]))
        .unwrap();
    assert_eq!(local.owner.kind, r9_rbac::OwnerKind::DomainMember);
    assert_eq!(local.owner.provider_slot, 0);
    assert_eq!(local.owner.uid, WIDE);
    assert_eq!(local.mapped_uid, Some(uid(WIDE)));
    assert_eq!(local.active_roles(), &[3, 5]);
    assert!(local.effective_groups.contains(64));
    assert!(local.effective_groups.contains(IMPORT));
    assert!(!local.effective_groups.contains(8192));
    let scope0 = local.evaluate_scope(&r9_rbac::PolicyScopeIndex::new(&policy), 0);
    assert!(scope0.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::STAT)));
    assert!(scope0.contains(PermMask::LEASE_READ.union(PermMask::LEASE_WRITE)));
    assert!(!scope0.contains(PermMask::WRITE));
    let scope1 = local.evaluate_scope(&r9_rbac::PolicyScopeIndex::new(&policy), 1);
    assert!(scope1.contains(PermMask::WALK.union(PermMask::WRITE).union(PermMask::LEASE_READ)));
    assert!(!scope1.contains(PermMask::READ));
    let scope2 = local.evaluate_scope(&r9_rbac::PolicyScopeIndex::new(&policy), 2);
    assert_eq!(scope2, PermMask::WALK.union(PermMask::READ));

    // Claim gid and required-set conjunction, and provider group ceiling.
    let no_gid = policy.resolve_principal(0, uid(WIDE), &set(&[64])).unwrap();
    assert_eq!(no_gid.active_roles(), &[3]);
    let missing_required = policy.resolve_principal(0, uid(WIDE), &set(&[IMPORT])).unwrap();
    assert_eq!(missing_required.active_roles(), &[3]);
    assert!(policy.resolve_principal(0, uid(12345), &set(&[])).is_none());

    // DROP_ROLES suppresses defaults and claims while explicit roles remain.
    let dropped = policy.resolve_principal(0, uid(MAX), &set(&[64, IMPORT])).unwrap();
    assert_eq!(dropped.active_roles(), &[3]);
    let explicit_only = policy.resolve_principal(0, uid(1), &set(&[0, IMPORT])).unwrap();
    assert_eq!(explicit_only.active_roles(), &[3, 5]);
    assert_eq!(
        explicit_only.evaluate_scope(&r9_rbac::PolicyScopeIndex::new(&policy), 0),
        PermMask::WALK
            .union(PermMask::READ)
            .union(PermMask::STAT)
            .union(PermMask::LEASE_READ)
            .union(PermMask::LEASE_WRITE)
    );

    // Foreign explicit projection, origin/serving boundary and full-width IDs.
    let foreign = policy
        .resolve_principal(7, uid(WIDE), &set(&[64, MAX]))
        .unwrap();
    assert_eq!(foreign.owner.kind, r9_rbac::OwnerKind::Federated);
    assert_eq!(foreign.owner.provider_slot, 7);
    assert_eq!(foreign.mapped_uid, Some(uid(4_294_967_295)));
    assert_eq!(foreign.effective_groups.iter().collect::<Vec<_>>(), vec![64, IMPORT]);
    let foreign_one = policy.resolve_principal(7, uid(WIDE), &set(&[MAX])).unwrap();
    assert_eq!(foreign_one.effective_groups.iter().collect::<Vec<_>>(), vec![IMPORT]);
    let foreign_none = policy.resolve_principal(7, uid(MAX), &set(&[64])).unwrap();
    assert_eq!(foreign_none.active_roles(), &[4]);
    assert_eq!(foreign_none.effective_groups.iter().collect::<Vec<_>>(), vec![64]);

    // Anonymous uses explicit header role and header permission ceiling.
    let anon = policy.resolve_anonymous();
    assert_eq!(anon.owner.kind, r9_rbac::OwnerKind::Anonymous);
    assert_eq!(anon.owner.uid, 0);
    assert_eq!(anon.active_roles(), &[ANON_ROLE]);
    assert_eq!(
        anon.evaluate_scope(&r9_rbac::PolicyScopeIndex::new(&policy), 0),
        PermMask::WALK.union(PermMask::READ)
    );

    // Disabled provider has empty ceiling, no default/claim roles, empty groups.
    let mut disabled_tables = fixture_tables();
    disabled_tables.providers[1].enabled = false;
    let disabled_image = encode_with(
        &disabled_tables,
        &root(),
        USERS,
        DIRECTORY_SEQ,
        &params(SEQ),
    )
    .unwrap();
    let disabled = decode(&disabled_image).unwrap();
    let denied = disabled
        .resolve_principal(7, uid(WIDE), &set(&[64, MAX]))
        .unwrap();
    assert!(denied.active_roles().is_empty());
    assert_eq!(denied.perm_ceiling, PermMask::EMPTY);
    assert!(denied.effective_groups.is_empty());
    assert_eq!(
        denied.evaluate_scope(&r9_rbac::PolicyScopeIndex::new(&disabled), 0),
        PermMask::EMPTY
    );

    // Stateless cap check requires exact domain, scope ID and epoch.
    assert!(stateless_cap_epoch_current(&policy, domain(), 1, 2));
    assert!(!stateless_cap_epoch_current(&policy, domain(), 1, 1));
    assert!(!stateless_cap_epoch_current(&policy, domain(), 0, 2));
    assert!(!stateless_cap_epoch_current(&policy, Domain::from_name("other"), 1, 2));
    assert!(!stateless_cap_epoch_current(&policy, domain(), 99, 1));

    // Lease audit revokes only holders losing required bits, by full-width UID.
    let mut old_tables = fixture_tables();
    old_tables.claims.clear();
    old_tables.principals[0].flags = 3;
    old_tables.principals[0].active_roles = vec![5];
    for rule in &mut old_tables.scope_role_rules {
        if rule.scope_id == 0 && rule.role_id == 5 {
            rule.allow = PermMask::READ.union(PermMask::LEASE_READ);
        }
    }
    let old_image = encode_with(&old_tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ)).unwrap();
    let old = decode(&old_image).unwrap();
    let mut new_tables = old_tables.clone();
    for rule in &mut new_tables.scope_role_rules {
        if rule.scope_id == 0 && rule.role_id == 3 {
            rule.allow = rule.allow.difference(PermMask::LEASE_READ);
        }
    }
    let new_image =
        encode_with(&new_tables, &root(), USERS, DIRECTORY_SEQ, &params(SEQ + 1)).unwrap();
    let new = decode_at(&new_image, SEQ + 1, 5).unwrap();
    let holders = [
        LeaseHolder {
            client_id: 10,
            provider_slot: 0,
            uid: uid(WIDE),
            mode: LeaseMode::SharedRead,
        },
        LeaseHolder {
            client_id: 20,
            provider_slot: 0,
            uid: uid(1),
            mode: LeaseMode::SharedRead,
        },
        LeaseHolder {
            client_id: 30,
            provider_slot: 0,
            uid: uid(999),
            mode: LeaseMode::SharedRead,
        },
    ];
    assert_eq!(lease_clients_to_revoke(&old, &new, 0, &holders), vec![10]);
    assert_eq!(old.sequence(), SEQ);
    assert_eq!(new.sequence(), SEQ + 1);
}

#[test]
fn wire_primitive_types_and_constants_are_full_width_and_exact() {
    assert_eq!(wire::MAGIC, b"R9RBAC\0\0");
    assert_eq!(wire::MAGIC.len(), 8);
    assert_eq!(wire::HEADER_LEN, 208);
    assert_eq!(wire::SIG_LABEL, b"r9 rbac hdr sig\0".as_slice());
    assert_eq!(wire::BODY_LABEL, b"r9 rbac body\0".as_slice());
    assert_eq!(wire::SCOPE_KEY_LABEL, b"r9 rbac scope\0\0\0".as_slice());
    assert_eq!(wire::DIRECTORY_MAGIC, b"R9GROUP\0");
    assert_eq!(wire::MAX_IMAGE_BYTES, 1_048_576);
    assert_eq!(wire::MAX_ARENA_BYTES, 786_432);
    assert_eq!(wire::MAX_REFERENCED_BYTES, 2_097_152);
    assert_eq!(wire::CUMULATIVE_SET_LIMITS.bytes, 1_048_576);
    assert_eq!(wire::CUMULATIVE_SET_LIMITS.buckets, 32_768);
    assert_eq!(wire::CUMULATIVE_SET_LIMITS.containers, 65_536);
    assert_eq!(wire::CUMULATIVE_SET_LIMITS.members, 16_777_216);
    assert_eq!(wire::CUMULATIVE_SET_LIMITS.charge, 11_534_336);
    assert_eq!(wire::GROUP_LIMITS.bytes, 65_536);
    assert_eq!(wire::GROUP_LIMITS.buckets, 2_048);
    assert_eq!(wire::GROUP_LIMITS.containers, 4_096);
    assert_eq!(wire::GROUP_LIMITS.members, 1_048_576);
    assert_eq!(wire::GROUP_LIMITS.charge, 720_896);

    let domain = domain();
    let node = wire::decode_principal(&wire::encode_principal(&Principal::Node(
        domain,
        crypto::identity::NodeId([7; 16]),
    )))
    .unwrap();
    assert_eq!(node, Principal::Node(domain, crypto::identity::NodeId([7; 16])));
    let user = Principal::User(domain, uid(WIDE));
    assert_eq!(wire::decode_principal(&wire::encode_principal(&user)).unwrap(), user);
    assert_eq!(
        wire::decode_principal(&wire::encode_principal(&Principal::Anonymous)).unwrap(),
        Principal::Anonymous
    );
    let mut bad = wire::encode_principal(&user);
    bad[1] = 1;
    assert!(wire::decode_principal(&bad).is_err());
    let mut bad = wire::encode_principal(&Principal::Anonymous);
    bad[8] = 1;
    assert!(wire::decode_principal(&bad).is_err());
    let mut bad = wire::encode_principal(&user);
    bad[24..32].fill(0);
    assert!(wire::decode_principal(&bad).is_err());
    assert!(wire::decode_principal(&[0u8; 39]).is_err());
    assert!(wire::decode_principal(&[3u8; 40]).is_err());

    let reference = CertificateRef {
        domain,
        issuer_id: IssuerId::new(ISSUER_BYTES).unwrap(),
        serial: Serial::new(WIDE).unwrap(),
    };
    assert_eq!(
        wire::decode_certificate_ref(&wire::encode_certificate_ref(&reference)).unwrap(),
        reference
    );
    let mut bad = wire::encode_certificate_ref(&reference);
    bad[16..32].fill(0);
    assert!(wire::decode_certificate_ref(&bad).is_err());
    let mut bad = wire::encode_certificate_ref(&reference);
    bad[32..40].fill(0);
    assert!(wire::decode_certificate_ref(&bad).is_err());
    assert!(wire::decode_uid(&[0; 8]).is_err());
    assert_eq!(wire::decode_uid(&wire::encode_uid(uid(MAX))).unwrap(), uid(MAX));
    assert_eq!(wire::decode_gid(&wire::encode_gid(Gid(0))).unwrap(), Gid(0));
    assert_eq!(wire::decode_gid(&wire::encode_gid(Gid(MAX))).unwrap(), Gid(MAX));
    assert_eq!(SetRef::new(56, 32).end(), Some(88));
    assert_eq!(SetRef::new(u32::MAX, 2).end(), Some(u32::MAX as usize + 2));
}

