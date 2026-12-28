#![forbid(unsafe_code)]

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{
    AuthorityKey, Domain, Gid, IssuerId, KeyId, RootPin, Uid, directory,
};
use ds::idset64::IdSet64;
use r9_rbac::quota::{
    OwnerKind, QuotaBinding, QuotaBindingKind, QuotaOwnerKey, QuotaProfile, QuotaProfileId,
    parse_qos_class, parse_quantity,
};
use r9_rbac::wire::{self, MAX_ARENA_BYTES, MAX_IMAGE_BYTES};
use r9_rbac::{
    EffectivePermission, HandleCheck, HandlePermit, PermMask, PolicyTables, PrincipalRecord,
    ProviderRecord, QuotaError, QuotaPolicy, RbacError, ResolvedPrincipalCtx, ScopeMode,
    ScopeRecord, ScopeRuleEntry, SigningParams, decode_and_verify, encode_signed_policy,
};

const SEED: [u8; 32] = [7u8; 32];
const USERS: &[u8] = b"1000:alice::\n5001:bob::\n";

fn domain_hash() -> [u8; 16] {
    crypto::mac::hash_auth_domain("acme.r9")
}

fn root() -> RootPin {
    RootPin {
        domain: Domain::from_name("acme.r9"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn directory() -> VerifiedDirectory<'static> {
    let pin = root();
    let sig = directory::sign(&pin, 1, USERS, &SEED).unwrap();
    VerifiedDirectory::verify(&sig, USERS, &pin, 1).unwrap()
}

fn empty_set() -> IdSet64 {
    IdSet64::new()
}

fn base_tables() -> PolicyTables {
    let domain_hash = domain_hash();
    let scope = |scope_id, parent_scope_id, canon_path: &str| ScopeRecord {
        scope_id,
        parent_scope_id,
        canon_path: canon_path.to_string(),
        path_hash64: wire::scope_path_hash64(&domain_hash, canon_path),
        scope_mode: ScopeMode::ExplicitAcl,
        stateless_epoch: 1,
        flags: 0,
    };
    PolicyTables {
        domain_hash,
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
        anon_role: Some(2),
        providers: vec![
            ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: empty_set(),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 60,
            },
            ProviderRecord {
                provider_slot: 3,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: [0x33; 16],
                group_ceiling: empty_set(),
                allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ),
                default_roles: vec![10],
                max_crl_staleness_sec: 60,
            },
        ],
        claims: Vec::new(),
        scopes: vec![scope(0, 0, "/"), scope(1, 0, "/gpu"), scope(2, 1, "/gpu/0")],
        scope_role_rules: vec![
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 10,
                allow: PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE),
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 11,
                allow: PermMask::READ,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 10,
                allow: PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE),
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 2,
                role_id: 10,
                allow: PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE),
                guard_deny: PermMask::EMPTY,
            },
        ],
        principals: vec![
            PrincipalRecord {
                provider_slot: 0,
                flags: 1,
                uid: Uid::new(1000).unwrap(),
                mapped_uid: Uid::new(1000).unwrap(),
                projected_groups: empty_set(),
                active_roles: vec![10],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 3,
                flags: 0,
                uid: Uid::new(5000).unwrap(),
                mapped_uid: Uid::new(5001).unwrap(),
                projected_groups: empty_set(),
                active_roles: Vec::new(),
                overrides: Vec::new(),
            },
        ],
        projections: Vec::new(),
        quota: QuotaPolicy::default(),
    }
}

fn profile(sustained_bps: u64, burst_bytes: u32, max_iops: u32, fids: u16, qos: u8, flags: u8) -> QuotaProfile {
    QuotaProfile {
        sustained_bps,
        burst_bytes,
        max_iops,
        max_stateful_fids: fids,
        qos_class: qos,
        flags,
    }
}

#[allow(clippy::too_many_arguments)]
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

fn quota_policy() -> QuotaPolicy {
    let profiles = vec![
        QuotaProfile::unlimited(),
        QuotaProfile::default_anon(),
        // 2: high member role
        profile(100_000_000, 16_000_000, 5000, 2048, 1, 0x01),
        // 3: lower member role (dominated by 2)
        profile(25_000_000, 8_000_000, 1000, 256, 2, 0x01),
        // 4: /gpu guardrail
        profile(5_000_000, 1_000_000, 150, 32, 2, 0x02),
        // 5: provider ceiling
        profile(2_000_000, 512_000, 100, 16, 2, 0x04),
        // 6: direct principal override
        profile(50_000_000, 8_000_000, 1000, 128, 1, 0x00),
        // 7: role-scope narrow
        profile(40_000_000, 4_000_000, 800, 64, 1, 0x01),
        // 8: scope default
        profile(10_000_000, 2_000_000, 300, 64, 1, 0x00),
    ];
    let mut bindings = vec![
        binding(QuotaBindingKind::RoleDefault, false, 0, 0, 10, 0, 2),
        binding(QuotaBindingKind::RoleDefault, false, 0, 0, 11, 0, 3),
        binding(QuotaBindingKind::ProviderCeiling, false, 0, 3, 0, 0, 5),
        binding(QuotaBindingKind::ScopeGuardrail, true, 1, 0, 0, 0, 4),
        binding(QuotaBindingKind::PrincipalOverride, false, 0, 0, 0, 1000, 6),
        binding(QuotaBindingKind::PrincipalOverride, true, 2, 0, 0, 1000, 6),
        binding(QuotaBindingKind::RoleScopeQuota, true, 2, 0, 10, 0, 7),
        binding(QuotaBindingKind::ScopeDefault, true, 0, 0, 0, 0, 8),
    ];
    bindings.sort_by_key(QuotaBinding::selector_key);
    let qp = QuotaPolicy { profiles, bindings };
    qp.validate().unwrap();
    qp
}

fn params(seq: u64) -> SigningParams {
    SigningParams {
        issuer_kid: 1,
        flags: 0,
        policy_seq: seq,
        issued_epoch: 1,
        min_valid_epoch: 0,
    }
}

fn sign(seq: u64, quota: &QuotaPolicy) -> Vec<u8> {
    let mut tables = base_tables();
    tables.quota = quota.clone();
    encode_signed_policy(&DalekEd25519, &SEED, &tables, &directory(), &params(seq)).unwrap()
}

fn decode(bytes: &[u8], seq: u64) -> Result<r9_rbac::DecodedPolicy, RbacError> {
    decode_and_verify(
        &DalekEd25519,
        bytes,
        &domain_hash(),
        seq,
        1,
        &root(),
        &directory(),
    )
}

fn resign(bytes: &mut [u8]) {
    let layout = wire::section_layout(
        u32::from_le_bytes(bytes[48..52].try_into().unwrap()),
        u32::from_le_bytes(bytes[52..56].try_into().unwrap()),
        u32::from_le_bytes(bytes[56..60].try_into().unwrap()),
        u32::from_le_bytes(bytes[60..64].try_into().unwrap()),
        u32::from_le_bytes(bytes[64..68].try_into().unwrap()),
        u32::from_le_bytes(bytes[68..72].try_into().unwrap()),
        u32::from_le_bytes(bytes[72..76].try_into().unwrap()),
        u32::from_le_bytes(bytes[76..80].try_into().unwrap()),
        u32::from_le_bytes(bytes[80..84].try_into().unwrap()),
    )
    .unwrap();
    let _ = layout;
    let digest = r9_rbac::body_digest(&bytes[208..]);
    bytes[112..144].copy_from_slice(&digest);
    let sig = DalekEd25519.sign(&SEED, r9_rbac::RBAC_SIG_DOMAIN, &bytes[0..144]);
    bytes[144..208].copy_from_slice(&sig);
}

#[test]
fn unified_image_roundtrips_and_default_quota_is_canonical() {
    let quota = quota_policy();
    let bytes = sign(42, &quota);
    assert_eq!(&bytes[0..8], b"R9RBAC\0\0");
    assert_eq!(&bytes[8..10], &[0, 0]);
    assert!(bytes.len() <= MAX_IMAGE_BYTES);
    let decoded = decode(&bytes, 42).unwrap();
    assert_eq!(decoded.header.policy_seq, 42);
    assert_eq!(decoded.header.issuer_kid, 1);
    assert_eq!(decoded.header.anon_role_id, Some(2));
    assert!(decoded.header.anon_has_role());
    assert_eq!(decoded.header.issuer_id, root().key.issuer_id);
    assert_eq!(decoded.header.domain_hash, domain_hash());
    assert_eq!(decoded.quota, quota);
    assert_eq!(decoded.directory.sequence, 1);
    assert_eq!(decoded.directory.user_labels, vec!["alice", "bob"]);

    assert!(matches!(decode(&bytes, 43), Err(RbacError::StalePolicySequence)));
    let seed = &SEED;
    let pubkey = DalekEd25519.pubkey_from_seed(seed);
    let _ = pubkey;
    assert!(matches!(
        decode_and_verify(
            &DalekEd25519,
            &bytes,
            &domain_hash(),
            42,
            0,
            &root(),
            &directory()
        ),
        Err(RbacError::StalePolicyEpoch)
    ));

    let default_quota = QuotaPolicy::default();
    assert_eq!(default_quota.profiles.len(), 2);
    let default_bytes = sign(7, &default_quota);
    assert_eq!(&default_bytes[0..8], b"R9RBAC\0\0");
    assert_eq!(decode(&default_bytes, 7).unwrap().quota, default_quota);
}

#[test]
fn decode_rejects_malformed_quota_sections() {
    let bytes = sign(1, &quota_policy());
    let layout = wire::section_layout(
        u32::from_le_bytes(bytes[48..52].try_into().unwrap()),
        u32::from_le_bytes(bytes[52..56].try_into().unwrap()),
        u32::from_le_bytes(bytes[56..60].try_into().unwrap()),
        u32::from_le_bytes(bytes[60..64].try_into().unwrap()),
        u32::from_le_bytes(bytes[64..68].try_into().unwrap()),
        u32::from_le_bytes(bytes[68..72].try_into().unwrap()),
        u32::from_le_bytes(bytes[72..76].try_into().unwrap()),
        u32::from_le_bytes(bytes[76..80].try_into().unwrap()),
        u32::from_le_bytes(bytes[80..84].try_into().unwrap()),
    )
    .unwrap();
    let profile_reserved = layout.quota_profiles.start + 20;
    let mut tampered = bytes.clone();
    tampered[profile_reserved] = 1;
    resign(&mut tampered);
    assert!(matches!(decode(&tampered, 1), Err(RbacError::InvalidQuotaRecord)));

    let profile0 = layout.quota_profiles.start;
    let mut tampered = bytes.clone();
    tampered[profile0..profile0 + 8].copy_from_slice(&0u64.to_le_bytes());
    resign(&mut tampered);
    assert!(matches!(decode(&tampered, 1), Err(RbacError::InvalidQuotaRecord)));

    let binding_reserved = layout.quota_bindings.start + 18;
    let mut tampered = bytes.clone();
    tampered[binding_reserved] = 1;
    resign(&mut tampered);
    assert!(matches!(decode(&tampered, 1), Err(RbacError::InvalidQuotaRecord)));

    let mut tampered = bytes.clone();
    tampered[layout.quota_bindings.start + 1] = 2;
    resign(&mut tampered);
    assert!(matches!(decode(&tampered, 1), Err(RbacError::InvalidQuotaRecord)));
    assert!(layout.arena.end <= MAX_IMAGE_BYTES);
    assert_eq!(layout.arena.len(), MAX_ARENA_BYTES.min(layout.arena.len()));
}

#[test]
fn quota_lattice_join_meet_provider_and_anon_ceiling() {
    let quota = quota_policy();
    assert_eq!(quota.profile(QuotaProfileId(0)).unwrap(), &QuotaProfile::unlimited());
    assert_eq!(quota.profile(QuotaProfileId(1)).unwrap(), &QuotaProfile::default_anon());
    assert_eq!(quota.profile(QuotaProfileId(0xFFFF)), Err(QuotaError::InvalidQuotaId));

    let bytes = sign(9, &quota);
    let policy = decode(&bytes, 9).unwrap();

    let member = policy
        .resolve_principal(0, Uid::new(1000).unwrap(), &empty_set())
        .unwrap();
    let eff = policy.effective_permission(&member, 2).unwrap();
    assert!(eff.perm_mask.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)));
    assert_eq!(eff.quota, *quota.profile(QuotaProfileId(4)).unwrap());
    assert_eq!(eff.quota_id, Some(QuotaProfileId(4)));

    let multi = ResolvedPrincipalCtx::new(
        9,
        QuotaOwnerKey::domain_member(Uid::new(2000).unwrap()),
        Some(Uid::new(2000).unwrap()),
        empty_set(),
        PermMask::ALL_V1,
        vec![10, 11],
        Vec::new(),
    );
    let eff_join = policy.effective_permission(&multi, 0).unwrap();
    assert_eq!(eff_join.quota.sustained_bps, 10_000_000);
    assert_eq!(eff_join.quota.qos_class, 1);

    let fed = policy
        .resolve_principal(3, Uid::new(5000).unwrap(), &empty_set())
        .unwrap();
    let eff_fed = policy.effective_permission(&fed, 0).unwrap();
    let expected = profile(2_000_000, 512_000, 100, 16, 2, 0x04);
    assert_eq!(eff_fed.quota, expected);
    assert_eq!(eff_fed.quota_id, Some(QuotaProfileId(5)));

    let anon = policy.resolve_anonymous();
    assert_eq!(anon.owner.kind, OwnerKind::Anonymous);
    assert_eq!(anon.owner.uid, 0);
    assert_eq!(anon.active_roles(), &[2]);
    let eff_anon = policy.effective_permission(&anon, 0).unwrap();
    assert_eq!(eff_anon.quota, QuotaProfile::default_anon());
    assert_eq!(eff_anon.quota_id, Some(QuotaProfileId(1)));
}

#[test]
fn single_role_quota_without_scope_default_stays_canonical() {
    let mut quota = quota_policy();
    quota.bindings.retain(|binding| binding.kind != QuotaBindingKind::ScopeDefault);
    quota.validate().unwrap();
    let bytes = sign(10, &quota);
    let policy = decode(&bytes, 10).unwrap();
    let member = ResolvedPrincipalCtx::new(
        10,
        QuotaOwnerKey::domain_member(Uid::new(2000).unwrap()),
        Some(Uid::new(2000).unwrap()),
        empty_set(),
        PermMask::ALL_V1,
        vec![10],
        Vec::new(),
    );
    let eff = policy.effective_permission(&member, 0).unwrap();
    assert_eq!(eff.quota, *quota.profile(QuotaProfileId(2)).unwrap());
    assert_eq!(eff.quota_id, Some(QuotaProfileId(2)));
    let active = profile(10_000_000, 2_000_000, 300, 64, 1, 0x01);
    assert_eq!(QuotaProfile::unlimited().join(active), QuotaProfile::unlimited());
    assert_eq!(active.join(QuotaProfile::unlimited()), QuotaProfile::unlimited());
}

#[test]
fn full_u64_fencing_does_not_alias_across_u32_max_and_2_pow_32() {
    let bytes = sign(u32::MAX as u64, &quota_policy());
    let policy = decode(&bytes, u32::MAX as u64).unwrap();
    let member = policy
        .resolve_principal(0, Uid::new(1000).unwrap(), &empty_set())
        .unwrap();
    let eff = policy.effective_permission(&member, 2).unwrap();
    let quota4 = *policy.quota.profile(QuotaProfileId(4)).unwrap();

    let mut permit =
        HandlePermit::new_effective(2, PermMask::READ, u32::MAX as u64, eff.quota);
    assert_eq!(permit.check_effective(eff, u32::MAX as u64), HandleCheck::Current);
    assert_eq!(permit.check_effective(eff, 1u64 << 32), HandleCheck::Revalidated);
    assert_eq!(permit.validated_policy_seq, 1u64 << 32);
    assert_eq!(
        permit.check_effective(eff, u32::MAX as u64),
        HandleCheck::Revalidated,
        "moving backwards in generation is not a fast-path hit"
    );

    let denied = EffectivePermission {
        perm_mask: PermMask::EMPTY,
        quota_id: Some(QuotaProfileId(4)),
        quota: quota4,
    };
    let mut stale = HandlePermit::new(2, PermMask::READ, u32::MAX as u64);
    assert_eq!(stale.check_effective(denied, 1u64 << 32), HandleCheck::Denied);
}

#[test]
fn full_width_binding_identity_and_owner_keys_do_not_alias() {
    let wide = (1u64 << 32) + 5;
    let b = binding(QuotaBindingKind::PrincipalOverride, false, 0, 0, 0, wide, 2);
    let raw = b.encode_le();
    assert_eq!(raw[8..16], wide.to_le_bytes());
    assert_eq!(QuotaBinding::decode_le(&raw).unwrap(), b);
    let low = binding(QuotaBindingKind::PrincipalOverride, false, 0, 0, 0, 5, 2);
    assert_ne!(b.selector_key(), low.selector_key());

    let owner = QuotaOwnerKey::domain_member(Uid::new(wide).unwrap());
    assert_eq!(owner.uid, wide);
    assert_ne!(owner, QuotaOwnerKey::domain_member(Uid::new(5).unwrap()));
    assert_ne!(QuotaOwnerKey::anonymous(), QuotaOwnerKey::system());
    assert_eq!(QuotaOwnerKey::anonymous().uid, 0);
    assert_eq!(QuotaOwnerKey::system().uid, 0);
}

#[test]
fn quantity_parser_is_canonical_and_overflow_checked() {
    assert_eq!(parse_quantity("1"), Ok(1));
    assert_eq!(parse_quantity("256K"), Ok(262_144));
    assert_eq!(parse_quantity("2M"), Ok(2_097_152));
    assert_eq!(parse_quantity("1GiB"), Ok(1_073_741_824));
    assert_eq!(parse_quantity("1T"), Ok(1_099_511_627_776));
    assert_eq!(parse_quantity("18446744073709551615"), Ok(u64::MAX));
    for bad in ["", "-1", "+1", "1.5M", "1m", " 1M", "1 M", "16E", "999999999999999999999T"] {
        assert_eq!(parse_quantity(bad), Err(QuotaError::InvalidQuantity), "bad={bad}");
    }
    assert_eq!(parse_qos_class("critical"), Ok(0));
    assert_eq!(parse_qos_class("member"), Ok(1));
    assert_eq!(parse_qos_class("federated"), Ok(2));
    assert_eq!(parse_qos_class("scavenger"), Ok(3));
    assert_eq!(parse_qos_class("4"), Err(QuotaError::InvalidQuantity));
}

#[test]
fn malformed_profiles_bindings_and_canonical_serialization_fail() {
    let mut raw = QuotaProfile::unlimited().encode_le();
    raw[18] = 4;
    assert_eq!(QuotaProfile::decode_le(&raw), Err(QuotaError::InvalidQosClass));
    let mut raw = QuotaProfile::unlimited().encode_le();
    raw[19] = 0x80;
    assert_eq!(QuotaProfile::decode_le(&raw), Err(QuotaError::ReservedFlags));
    let mut raw = QuotaProfile::unlimited().encode_le();
    raw[20] = 1;
    assert_eq!(QuotaProfile::decode_le(&raw), Err(QuotaError::NonZeroReserved));
    assert_eq!(QuotaProfile::decode_le(&raw[..23]), Err(QuotaError::TruncatedRecord));

    let good = binding(QuotaBindingKind::RoleDefault, false, 0, 0, 10, 0, 2).encode_le();
    let mut bad = good;
    bad[1] = 2;
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::InvalidBindingShape));
    let mut bad = good;
    bad[18] = 1;
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::NonZeroReserved));
    let mut bad = good;
    bad[0] = 6;
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::InvalidBindingKind));
    let mut bad = good;
    bad[2..4].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::InvalidBindingShape));
    let mut bad = good;
    bad[16..18].copy_from_slice(&u16::MAX.to_le_bytes());
    assert_eq!(
        QuotaBinding::decode_le(&bad).map(|_| ()),
        Ok(()),
        "shape/reference validation happens in QuotaPolicy::validate"
    );

    let mut bad = quota_policy();
    bad.profiles[1] = QuotaProfile::unlimited();
    assert_eq!(bad.validate(), Err(QuotaError::MissingCanonicalProfile));
    let mut bad = quota_policy();
    bad.profiles[0] = QuotaProfile::default_anon();
    assert_eq!(bad.validate(), Err(QuotaError::MissingCanonicalProfile));
    let mut bad = quota_policy();
    bad.profiles.push(bad.profiles[2]);
    assert_eq!(bad.validate(), Err(QuotaError::DuplicateProfile));
    let mut bad = quota_policy();
    bad.profiles.push(QuotaProfile::unlimited());
    assert_eq!(bad.validate(), Err(QuotaError::DuplicateProfile));
    let mut bad = quota_policy();
    bad.bindings.swap(0, 1);
    assert_eq!(bad.validate(), Err(QuotaError::UnsortedBinding));
    let mut bad = quota_policy();
    bad.bindings[0].quota_id = QuotaProfileId(0xFFFF);
    assert_eq!(bad.validate(), Err(QuotaError::InvalidQuotaId));
    let mut bad = quota_policy();
    let mut duplicate = bad.bindings[0].clone();
    duplicate.quota_id = QuotaProfileId(2);
    bad.bindings.push(duplicate);
    bad.bindings.sort_by_key(QuotaBinding::selector_key);
    assert_eq!(bad.validate(), Err(QuotaError::DuplicateBinding));

    let mut bad = quota_policy();
    bad.bindings[0].quota_id = QuotaProfileId(0xFFFF);
    let mut tables = base_tables();
    tables.quota = bad;
    assert!(encode_signed_policy(
        &DalekEd25519,
        &SEED,
        &tables,
        &directory(),
        &params(1)
    )
    .is_err());

    let mut bad = quota_policy();
    let duplicate = bad.bindings[0].clone();
    bad.bindings.push(duplicate);
    let mut tables = base_tables();
    tables.quota = bad;
    assert!(encode_signed_policy(
        &DalekEd25519,
        &SEED,
        &tables,
        &directory(),
        &params(1)
    )
    .is_err());

    let mut acid = quota_policy();
    acid.bindings.push(binding(
        QuotaBindingKind::PrincipalOverride,
        false,
        0,
        0,
        0,
        9999,
        2,
    ));
    acid.bindings.sort_by_key(QuotaBinding::selector_key);
    acid.validate().unwrap();
    let mut tables = base_tables();
    tables.quota = acid;
    assert!(encode_signed_policy(
        &DalekEd25519,
        &SEED,
        &tables,
        &directory(),
        &params(1)
    )
    .is_err());
    assert_eq!(Gid(0).0, 0);
}
