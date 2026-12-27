#![forbid(unsafe_code)]

use crypto::cert::{DalekEd25519, Ed25519Signer};
use r9_rbac::quota::{
    QuotaBinding, QuotaBindingKind, QuotaProfile, QuotaProfileId, parse_qos_class, parse_quantity,
};
use r9_rbac::{
    ANON_ROLE_ID, ANON_UID, HandleCheck, HandlePermit, PermMask, PolicyTables, PrincipalRecord,
    ProviderRecord, QuotaError, QuotaPolicy, RbacError, ScopeMode, ScopeRecord, ScopeRuleEntry,
    SigningParams, decode_and_verify, decode_and_verify_v2, encode_signed_policy_v2,
};

fn domain_hash() -> [u8; 16] {
    crypto::cert::hash_auth_domain("acme.r9")
}

fn base_tables() -> PolicyTables {
    PolicyTables {
        domain_hash: domain_hash(),
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
        providers: vec![
            ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash(),
                allowed_groups64_ceiling: u64::MAX,
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 60,
            },
            ProviderRecord {
                provider_slot: 3,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: [0x33; 16],
                allowed_groups64_ceiling: u64::MAX,
                allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ),
                default_roles: vec![10],
                max_crl_staleness_sec: 60,
            },
        ],
        claim_maps: Vec::new(),
        scopes: vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: 1,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 1,
                parent_scope_id: 0,
                canon_path: "/gpu".to_string(),
                path_hash64: 2,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 1,
                canon_path: "/gpu/0".to_string(),
                path_hash64: 3,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ],
        scope_role_rules: vec![
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 10,
                allow: PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE),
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
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 11,
                allow: PermMask::READ,
                guard_deny: PermMask::EMPTY,
            },
        ],
        principals: vec![PrincipalRecord {
            provider_slot: 0,
            flags: 0,
            principal_uid: 1000,
            mapped_local_uid: 1000,
            projected_groups64: 0,
            active_roles: vec![10],
            overrides: Vec::new(),
        }],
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

fn binding(
    kind: QuotaBindingKind,
    scope_id: u16,
    provider_slot: u16,
    subject_id: u16,
    principal_uid: u32,
    quota_id: u16,
) -> QuotaBinding {
    QuotaBinding {
        kind,
        scope_id,
        provider_slot,
        subject_id,
        principal_uid,
        quota_id: QuotaProfileId(quota_id),
    }
}

fn quota_policy() -> QuotaPolicy {
    let mut profiles = vec![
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
    profiles[2].flags |= 0x01;
    let mut bindings = vec![
        // kind 0 RoleDefault, scope 0xFFFF
        binding(QuotaBindingKind::RoleDefault, 0xFFFF, 0, 10, 0, 2),
        binding(QuotaBindingKind::RoleDefault, 0xFFFF, 0, 11, 0, 3),
        // kind 1 ProviderCeiling
        binding(QuotaBindingKind::ProviderCeiling, 0xFFFF, 3, 0, 0, 5),
        // kind 2 ScopeGuardrail
        binding(QuotaBindingKind::ScopeGuardrail, 1, 0, 0, 0, 4),
        // kind 3 PrincipalOverride: wildcard then exact /gpu/0 (both valid keys)
        binding(QuotaBindingKind::PrincipalOverride, 0xFFFF, 0, 0, 1000, 6),
        // kind 4 RoleScopeQuota
        binding(QuotaBindingKind::RoleScopeQuota, 2, 0, 10, 0, 7),
        // kind 5 ScopeDefault
        binding(QuotaBindingKind::ScopeDefault, 0, 0, 0, 0, 8),
    ];
    // exactly the canonical order validate() requires
    bindings.sort_by_key(|b| {
        (
            b.kind as u8,
            b.scope_id,
            b.provider_slot,
            b.subject_id,
            b.principal_uid,
            b.quota_id.0,
        )
    });
    let qp = QuotaPolicy { profiles, bindings };
    qp.validate().unwrap();
    qp
}

fn sign(seq: u64, quota: &QuotaPolicy) -> Vec<u8> {
    let seed = [7u8; 32];
    let params = SigningParams {
        issuer_kid: 1,
        flags: 0,
        policy_seq: seq,
        issued_epoch: 1,
        min_valid_epoch: 0,
    };
    encode_signed_policy_v2(&DalekEd25519, &seed, &base_tables(), quota, &params).unwrap()
}

fn resign(bytes: &mut [u8]) {
    let seed = [7u8; 32];
    let digest = r9_rbac::body_digest(&bytes[160..]);
    bytes[64..96].copy_from_slice(&digest);
    let sig = DalekEd25519.sign(&seed, r9_rbac::RBAC_SIG_DOMAIN, &bytes[0..96]);
    bytes[96..160].copy_from_slice(&sig);
}

#[test]
fn v2_roundtrips_and_v1_decoder_rejects_v2_without_breaking_v1() {
    let quota = quota_policy();
    let bytes = sign(42, &quota);
    assert_eq!(&bytes[0..8], b"R9RBAC02");
    assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 2);
    let seed = [7u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let decoded = decode_and_verify_v2(
        &DalekEd25519,
        &bytes,
        &domain_hash(),
        42,
        |_| Some(pubkey),
    )
    .unwrap();
    assert_eq!(decoded.header().policy_seq, 42);
    assert_eq!(decoded.header().version, 2);
    assert_eq!(decoded.quota, quota);

    assert!(matches!(
        decode_and_verify(&DalekEd25519, &bytes, &domain_hash(), 42, |_| Some(pubkey)),
        Err(RbacError::BadMagicOrVersion)
    ));
    assert!(matches!(
        decode_and_verify_v2(&DalekEd25519, &bytes, &domain_hash(), 43, |_| Some(pubkey)),
        Err(RbacError::StalePolicySequence)
    ));
}

#[test]
fn v2_decode_rejects_malformed_quota_sections() {
    let quota = quota_policy();
    let bytes = sign(1, &quota);
    let seed = [7u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);

    // Flip a profile reserved byte (first profile record is the 24 bytes after
    // header + sections 0..4 + ext header).
    let ext_off = 160
        + 2 * 48
        + 3 * 24
        + 4 * 8
        + 1 * 24;
    let mut tampered = bytes.clone();
    tampered[ext_off] ^= 1; // model magic broken
    assert!(decode_and_verify_v2(&DalekEd25519, &tampered, &domain_hash(), 1, |_| Some(pubkey)).is_err());

    // Resign after mutating the profile reserved bytes so validation, not the
    // body digest, is what rejects the record.
    let profile0_reserved = ext_off + 32 + 20;
    let mut tampered = bytes.clone();
    tampered[profile0_reserved] = 1;
    resign(&mut tampered);
    assert!(matches!(
        decode_and_verify_v2(&DalekEd25519, &tampered, &domain_hash(), 1, |_| Some(pubkey)),
        Err(RbacError::InvalidQuotaRecord)
    ));

}

#[test]
fn quota_lattice_join_meet_provider_and_anon_ceiling() {
    let quota = quota_policy();
    assert_eq!(quota.profile(QuotaProfileId(0)).unwrap(), &QuotaProfile::unlimited());
    assert_eq!(
        quota.profile(QuotaProfileId(1)).unwrap(),
        &QuotaProfile::default_anon()
    );
    assert_eq!(quota.profile(QuotaProfileId(0xFFFF)), Err(QuotaError::InvalidQuotaId));

    let bytes = sign(9, &quota);
    let seed = [7u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let policy = decode_and_verify_v2(
        &DalekEd25519,
        &bytes,
        &domain_hash(),
        9,
        |_| Some(pubkey),
    )
    .unwrap();

    // Member at /gpu/0: role10 profile2, role-scope narrow profile7, direct
    // override profile6, then /gpu guardrail profile4 clamps.
    let member = policy.resolve_principal(0, 1000, 0).unwrap();
    let eff = policy.effective_permission(&member, 2).unwrap();
    assert!(eff.perm_mask.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)));
    assert_eq!(eff.quota, *quota.profile(QuotaProfileId(4)).unwrap());
    assert_eq!(eff.quota_id, QuotaProfileId(4));

    // Multi-role join: role10 dominates role11 -> profile2.
    let multi = r9_rbac::ResolvedPrincipalCtx::new(
        9,
        0,
        2000,
        2000,
        0,
        PermMask::ALL_V1,
        vec![10, 11],
        Vec::new(),
    );
    let eff_join = policy.effective_permission(&multi, 0).unwrap();
    // ScopeDefault root profile8 is met after the role join, but role scope and
    // guardrail only apply where bound.
    assert_eq!(eff_join.quota.sustained_bps, 10_000_000);
    assert_eq!(eff_join.quota.qos_class, 1);

    // Provider ceiling is non-overridable.
    let fed = policy.resolve_principal(3, 0x8000_0001, 0).unwrap();
    let eff_fed = policy.effective_permission(&fed, 0).unwrap();
    let expected = profile(2_000_000, 512_000, 100, 16, 2, 0x04);
    assert_eq!(eff_fed.quota, expected);
    assert_eq!(eff_fed.quota_id, QuotaProfileId(5));

    // Anonymous aggregate ceiling always clamps to DEFAULT_ANON.
    let anon = policy.resolve_anonymous();
    assert_eq!(anon.principal_uid, ANON_UID);
    let eff_anon = policy.effective_permission(&anon, 0).unwrap();
    assert_eq!(eff_anon.quota, QuotaProfile::default_anon());
    assert_eq!(eff_anon.quota_id, QuotaProfileId(1));
    assert_eq!(anon.active_roles(), &[ANON_ROLE_ID]);
}

#[test]
fn single_role_quota_without_scope_default_stays_canonical() {
    let mut quota = quota_policy();
    quota.bindings.retain(|binding| binding.kind != QuotaBindingKind::ScopeDefault);
    quota.validate().unwrap();
    let bytes = sign(10, &quota);
    let seed = [7u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let policy = decode_and_verify_v2(
        &DalekEd25519,
        &bytes,
        &domain_hash(),
        10,
        |_| Some(pubkey),
    )
    .unwrap();
    let member = r9_rbac::ResolvedPrincipalCtx::new(
        10,
        0,
        2000,
        2000,
        0,
        PermMask::ALL_V1,
        vec![10],
        Vec::new(),
    );
    let eff = policy.effective_permission(&member, 0).unwrap();
    assert_eq!(eff.quota, *quota.profile(QuotaProfileId(2)).unwrap());
    assert_eq!(eff.quota_id, QuotaProfileId(2));
    let active = profile(10_000_000, 2_000_000, 300, 64, 1, 0x01);
    assert_eq!(QuotaProfile::unlimited().join(active), QuotaProfile::unlimited());
    assert_eq!(active.join(QuotaProfile::unlimited()), QuotaProfile::unlimited());
}

#[test]
fn full_u64_fencing_does_not_alias_across_u32_max_and_2_pow_32() {
    let bytes = sign(u32::MAX as u64, &quota_policy());
    let seed = [7u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let policy = decode_and_verify_v2(
        &DalekEd25519,
        &bytes,
        &domain_hash(),
        u32::MAX as u64,
        |_| Some(pubkey),
    )
    .unwrap();
    let member = policy.resolve_principal(0, 1000, 0).unwrap();
    let eff = policy.effective_permission(&member, 2).unwrap();

    let mut permit = HandlePermit::new_effective(
        2,
        PermMask::READ,
        u32::MAX as u64,
        QuotaProfileId(4),
    );
    assert_eq!(permit.check_effective(eff, u32::MAX as u64), HandleCheck::Current);
    // 2^32 aliases to 0 in low 32 bits; full u64 comparison must revalidate.
    assert_eq!(permit.check_effective(eff, 1u64 << 32), HandleCheck::Revalidated);
    assert_eq!(permit.validated_policy_seq, 1u64 << 32);
    assert_eq!(
        permit.check_effective(eff, u32::MAX as u64),
        HandleCheck::Revalidated,
        "moving backwards in generation is not a fast-path hit"
    );

    // Revoked permissions deny even when the low 32 bits match.
    let denied = r9_rbac::EffectivePermission {
        perm_mask: PermMask::EMPTY,
        quota_id: QuotaProfileId(4),
        quota: *policy.quota.profile(QuotaProfileId(4)).unwrap(),
    };
    let mut stale = HandlePermit::new(2, PermMask::READ, u32::MAX as u64);
    assert_eq!(stale.check_effective(denied, 1u64 << 32), HandleCheck::Denied);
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
    // Profile record validation.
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

    // Binding record validation.
    let good = binding(QuotaBindingKind::RoleDefault, 0xFFFF, 0, 10, 0, 2).encode_le();
    let mut bad = good;
    bad[1] = 1;
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::NonZeroReserved));
    let mut bad = good;
    bad[14] = 1;
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::NonZeroReserved));
    let mut bad = good;
    bad[0] = 6;
    assert_eq!(QuotaBinding::decode_le(&bad), Err(QuotaError::InvalidBindingKind));
    let mut bad = good;
    bad[12..14].copy_from_slice(&0xFFFFu16.to_le_bytes());
    assert_eq!(
        QuotaBinding::decode_le(&bad).map(|_| ()),
        Ok(()),
        "shape/reference validation happens in QuotaPolicy::validate"
    );

    // Policy canonical checks.
    let mut bad = quota_policy();
    bad.profiles[1] = QuotaProfile::unlimited();
    assert_eq!(bad.validate(), Err(QuotaError::MissingCanonicalProfile));
    let mut bad = quota_policy();
    bad.profiles.push(bad.profiles[2]);
    assert_eq!(bad.validate(), Err(QuotaError::DuplicateProfile));
    let mut bad = quota_policy();
    bad.bindings.swap(0, 1);
    assert_eq!(bad.validate(), Err(QuotaError::UnsortedBinding));
    let mut bad = quota_policy();
    bad.bindings[0].quota_id = QuotaProfileId(0xFFFF);
    assert_eq!(bad.validate(), Err(QuotaError::InvalidQuotaId));
    let mut bad = quota_policy();
    bad.bindings.push(bad.bindings[0].clone());
    bad.bindings.sort_by_key_for_test();
    assert_eq!(bad.validate(), Err(QuotaError::DuplicateBinding));

    // Signed encoding refuses an invalid quota table.
    let mut bad = quota_policy();
    bad.bindings.swap(0, 1);
    let seed = [7u8; 32];
    let params = SigningParams {
        issuer_kid: 1,
        flags: 0,
        policy_seq: 1,
        issued_epoch: 1,
        min_valid_epoch: 0,
    };
    assert!(encode_signed_policy_v2(
        &DalekEd25519,
        &seed,
        &base_tables(),
        &bad,
        &params
    )
    .is_err());
}

trait BindingSortExt {
    fn sort_by_key_for_test(&mut self);
}
impl BindingSortExt for Vec<QuotaBinding> {
    fn sort_by_key_for_test(&mut self) {
        self.sort_by_key(|b| {
            (
                b.kind as u8,
                b.scope_id,
                b.provider_slot,
                b.subject_id,
                b.principal_uid,
                b.quota_id.0,
            )
        });
    }
}
