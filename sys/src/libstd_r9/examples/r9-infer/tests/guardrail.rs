#![forbid(unsafe_code)]

use crypto::identity::Uid;
use r9_infer::guardrail::{
    AuthTier, GuardrailError, GuardedInference, InferenceLimits, InferenceScope,
    PrincipalCapability, SealedPrincipalClaims, SealedTransportBridge,
};
use r9_rbac::PermMask;

const BRIDGE_KEY: [u8; 32] = [0x77; 32];

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn claims(
    auth_tier: AuthTier,
    provider_slot: u16,
    principal_uid: Option<Uid>,
    mapped_uid: Option<Uid>,
    policy_seq: u64,
    perms: PermMask,
    scope: InferenceScope,
) -> SealedPrincipalClaims {
    SealedPrincipalClaims {
        provider_slot,
        auth_tier,
        principal_uid,
        mapped_uid,
        policy_seq,
        scope_id: 7,
        perm_mask: perms.0,
        scope,
    }
}

fn member_claims(uid_value: u64, policy_seq: u64, perms: PermMask, scope: InferenceScope) -> SealedPrincipalClaims {
    claims(
        AuthTier::DomainMember,
        0,
        Some(uid(uid_value)),
        Some(uid(uid_value)),
        policy_seq,
        perms,
        scope,
    )
}

fn member_cap(
    bridge: &SealedTransportBridge,
    uid_value: u64,
    policy_seq: u64,
    perms: PermMask,
) -> PrincipalCapability {
    bridge
        .issue(member_claims(uid_value, policy_seq, perms, InferenceScope::RemoteLlm))
        .expect("valid member capability")
}

fn anon_cap(bridge: &SealedTransportBridge, perms: PermMask) -> PrincipalCapability {
    bridge
        .issue(claims(
            AuthTier::Anonymous,
            0,
            None,
            None,
            1,
            perms,
            InferenceScope::RemoteLlm,
        ))
        .expect("valid anonymous capability")
}

fn admin_perms() -> PermMask {
    PermMask::READ
        .union(PermMask::WALK)
        .union(PermMask::STREAM)
        .union(PermMask::DELEGATE)
}

#[test]
fn missing_bridge_and_unauthenticated_identity_fail_closed() {
    let mut service = GuardedInference::new(BRIDGE_KEY, InferenceLimits::default());
    assert_eq!(service.load_model(None, "demo"), Err(GuardrailError::MissingCapability));
    assert_eq!(service.reset_model(None), Err(GuardrailError::MissingCapability));
    assert_eq!(service.create_session(None, "s"), Err(GuardrailError::MissingCapability));
    assert_eq!(
        service.submit_prompt(None, "s", b"hi", 1),
        Err(GuardrailError::MissingCapability)
    );
    assert_eq!(service.read_output(None, "s"), Err(GuardrailError::MissingCapability));
    assert_eq!(service.list_sessions(None), Err(GuardrailError::MissingCapability));
    assert_eq!(service.reset_sessions(None), Err(GuardrailError::MissingCapability));

    // A capability minted under a different sealed bridge key is rejected.
    let other_bridge = SealedTransportBridge::new([0x11; 32]);
    let foreign = other_bridge
        .issue(member_claims(1000, 1, admin_perms(), InferenceScope::RemoteLlm))
        .unwrap();
    assert_eq!(
        service.load_model(Some(&foreign), "demo"),
        Err(GuardrailError::InvalidCapability)
    );

    // Unauthenticated "uname" strings never enter the API; explicit anonymous
    // or missing UIDs at a real tier fail issuance.
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    assert_eq_issue_err(
        &bridge,
        claims(
            AuthTier::DomainMember,
            0,
            None,
            Some(uid(1000)),
            1,
            admin_perms(),
            InferenceScope::RemoteLlm,
        ),
        GuardrailError::InvalidIdentity,
    );
    assert_eq!(
        bridge.issue(claims(
            AuthTier::DomainMember,
            0,
            Some(uid(1000)),
            None,
            1,
            admin_perms(),
            InferenceScope::RemoteLlm,
        )),
        Err(GuardrailError::InvalidIdentity)
    );
    assert_eq!(
        bridge.issue(claims(
            AuthTier::Federated,
            0,
            Some(uid(42)),
            Some(uid(42)),
            1,
            admin_perms(),
            InferenceScope::ExportedGpu,
        )),
        Err(GuardrailError::InvalidIdentity)
    );
    assert_eq!(
        bridge.issue(claims(
            AuthTier::Federated,
            3,
            Some(uid(42)),
            Some(uid(0x8000_0001)),
            1,
            admin_perms(),
            InferenceScope::ExportedGpu,
        ))
        .is_ok(),
        true
    );
    assert_eq!(
        bridge.issue(claims(
            AuthTier::SystemPool,
            0,
            Some(uid(1)),
            None,
            1,
            admin_perms(),
            InferenceScope::RemoteLlm,
        )),
        Err(GuardrailError::InvalidIdentity)
    );
    assert_eq!(
        bridge.issue(claims(
            AuthTier::Anonymous,
            0,
            Some(uid(1)),
            None,
            1,
            admin_perms(),
            InferenceScope::RemoteLlm,
        )),
        Err(GuardrailError::InvalidIdentity)
    );
    // Reserved permission bits are rejected at issuance.
    let mut raw = member_claims(1000, 1, admin_perms(), InferenceScope::RemoteLlm);
    raw.perm_mask = admin_perms().0 | 0x8000;
    assert_eq!(bridge.issue(raw), Err(GuardrailError::InvalidIdentity));
}

fn assert_eq_issue_err(
    bridge: &SealedTransportBridge,
    claims: SealedPrincipalClaims,
    expected: GuardrailError,
) {
    assert_eq!(bridge.issue(claims), Err(expected));
}

#[test]
fn anonymous_and_system_pool_have_no_implicit_model_control() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let mut service = GuardedInference::new(BRIDGE_KEY, InferenceLimits::default());
    let anon = anon_cap(&bridge, admin_perms());
    assert!(anon.is_anonymous());
    assert_eq!(
        service.load_model(Some(&anon), "demo"),
        Err(GuardrailError::UnauthorizedModelControl)
    );
    assert_eq!(
        service.reset_model(Some(&anon)),
        Err(GuardrailError::UnauthorizedModelControl)
    );

    // Member without DELEGATE cannot control the model either.
    let member = member_cap(&bridge, 1000, 1, PermMask::READ.union(PermMask::STREAM));
    assert_eq!(
        service.load_model(Some(&member), "demo"),
        Err(GuardrailError::UnauthorizedModelControl)
    );
    // Explicit authenticated DELEGATE works.
    let admin = member_cap(&bridge, 1001, 1, admin_perms());
    service.load_model(Some(&admin), "demo-synthetic").unwrap();
    assert_eq!(service.model_label(), Some("demo-synthetic"));
    assert_eq!(
        service.load_model(Some(&admin), "https://evil.invalid/weights"),
        Err(GuardrailError::InvalidModelLabel)
    );
    assert_eq!(
        service.load_model(Some(&admin), &"x".repeat(129)),
        Err(GuardrailError::InvalidModelLabel)
    );
    service.reset_model(Some(&admin)).unwrap();
    assert_eq!(service.model_label(), None);

    // Shared system pool has no implicit permission: needs explicit READ/DELEGATE.
    let system_plain = bridge
        .issue(claims(
            AuthTier::SystemPool,
            0,
            None,
            None,
            1,
            PermMask::WALK,
            InferenceScope::RemoteLlm,
        ))
        .unwrap();
    assert_eq!(
        service.create_session(Some(&system_plain), "sys"),
        Err(GuardrailError::PermissionDenied)
    );
    assert_eq!(
        service.load_model(Some(&system_plain), "demo"),
        Err(GuardrailError::UnauthorizedModelControl)
    );
}

#[test]
fn ownership_session_limits_and_token_memory_bounds() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let limits = InferenceLimits {
        max_sessions_total: 3,
        max_sessions_per_principal: 2,
        max_principals: 2,
        max_prompt_bytes: 8,
        max_output_bytes: 12,
        max_tokens_per_turn: 8,
        max_tokens_total_per_principal: 5,
    };
    let mut service = GuardedInference::new(BRIDGE_KEY, limits);
    let admin = member_cap(&bridge, 1000, 1, admin_perms());
    service.load_model(Some(&admin), "demo").unwrap();
    service.create_session(Some(&admin), "s1").unwrap();
    service.create_session(Some(&admin), "s2").unwrap();
    assert_eq!(
        service.create_session(Some(&admin), "s3"),
        Err(GuardrailError::SessionLimitExceeded)
    );
    assert_eq!(
        service.create_session(Some(&admin), ".bad"),
        Err(GuardrailError::InvalidSessionName)
    );
    assert_eq!(service.read_output(Some(&admin), "s1"), Ok(0));
    let turn = service.submit_prompt(Some(&admin), "s1", b"hi", 1).unwrap();
    assert_eq!(turn.prompt_bytes, 2);
    assert_eq!(turn.output_bytes, 4);
    assert_eq!(turn.turns, 1);
    assert_eq!(service.read_output(Some(&admin), "s1"), Ok(4));
    // Prompt and output/token bounds.
    assert_eq!(
        service.submit_prompt(Some(&admin), "s1", b"123456789", 1),
        Err(GuardrailError::PromptTooLarge)
    );
    assert_eq!(
        service.submit_prompt(Some(&admin), "s1", b"", 1),
        Err(GuardrailError::PromptEmpty)
    );
    assert_eq!(
        service.submit_prompt(Some(&admin), "s1", b"x", 0),
        Err(GuardrailError::InvalidTokenRequest)
    );
    assert_eq!(
        service.submit_prompt(Some(&admin), "s1", b"x", 4),
        Err(GuardrailError::OutputTooLarge)
    );
    // Token budget accumulates across turns (1 + 3 = 4); next turn rejected.
    assert!(service.submit_prompt(Some(&admin), "s1", b"y", 3).is_ok());
    assert_eq!(
        service.submit_prompt(Some(&admin), "s1", b"z", 2),
        Err(GuardrailError::TokenBudgetExceeded)
    );
    assert_eq!(service.token_usage(Some(&admin)), Ok(4));

    // Foreign principal sees none of the owner's sessions and shares total cap.
    let other = member_cap(&bridge, 2000, 1, member_perms());
    assert_eq!(service.create_session(Some(&other), "other").unwrap(), ());
    assert_eq!(service.list_sessions(Some(&other)).unwrap().len(), 1);
    assert_eq!(
        service.submit_prompt(Some(&other), "s1", b"hi", 1),
        Err(GuardrailError::SessionNotFound)
    );
    assert_eq!(
        service.read_output(Some(&other), "s1"),
        Err(GuardrailError::SessionNotFound)
    );
    // Total cap reached: 2 owner + 1 other = 3.
    let third_perms = PermMask::READ.union(PermMask::STREAM);
    let third = member_cap(&bridge, 3000, 1, third_perms);
    assert_eq!(
        service.create_session(Some(&third), "third"),
        Err(GuardrailError::PrincipalLimitExceeded)
    );

    // Listing/resetting one principal never touches another.
    assert_eq!(service.reset_sessions(Some(&admin)).unwrap(), 2);
    assert_eq!(service.list_sessions(Some(&admin)).unwrap().len(), 0);
    assert_eq!(service.list_sessions(Some(&other)).unwrap().len(), 1);
    assert_eq!(service.total_session_count(), 1);
}

fn member_perms() -> PermMask {
    PermMask::READ.union(PermMask::STREAM)
}

#[test]
fn full_u64_policy_generation_and_scope_admission() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let mut service = GuardedInference::new(BRIDGE_KEY, InferenceLimits::default());
    let old_seq = u32::MAX as u64;
    let new_seq = 1u64 << 32;
    let admin_old = member_cap(&bridge, 1000, old_seq, admin_perms());
    service.load_model(Some(&admin_old), "demo").unwrap();
    service.create_session(Some(&admin_old), "chat").unwrap();
    let t1 = service.submit_prompt(Some(&admin_old), "chat", b"hello", 1).unwrap();
    assert_eq!(t1.policy_seq, old_seq);

    // 2^32 must not alias the low 32 bits of u32::MAX.
    let admin_new = member_cap(&bridge, 1000, new_seq, admin_perms());
    let t2 = service.submit_prompt(Some(&admin_new), "chat", b"hello", 1).unwrap();
    assert_eq!(t2.policy_seq, new_seq);
    assert_eq!(service.list_sessions(Some(&admin_new)).unwrap()[0].policy_seq, new_seq);
    assert_eq!(
        service.submit_prompt(Some(&admin_old), "chat", b"hello", 1),
        Err(GuardrailError::StalePolicySequence)
    );

    // Scope admission: ExportedGpu requires STREAM|EXEC; RemoteLlm needs STREAM.
    let gpu_no_exec = bridge
        .issue(member_claims(
            4000,
            1,
            PermMask::READ.union(PermMask::STREAM),
            InferenceScope::ExportedGpu,
        ))
        .unwrap();
    service.create_session(Some(&gpu_no_exec), "gpu").unwrap();
    assert_eq!(
        service.submit_prompt(Some(&gpu_no_exec), "gpu", b"x", 1),
        Err(GuardrailError::PermissionDenied)
    );
    let gpu_ok = bridge
        .issue(member_claims(
            4000,
            1,
            PermMask::READ.union(PermMask::STREAM).union(PermMask::EXEC),
            InferenceScope::ExportedGpu,
        ))
        .unwrap();
    assert!(service.submit_prompt(Some(&gpu_ok), "gpu", b"x", 1).is_ok());

    // Federated identity is preserved in ownership/policy metadata.
    let fed = bridge
        .issue(claims(
            AuthTier::Federated,
            3,
            Some(uid(0x8000_0001)),
            Some(uid(0x8000_0001)),
            9,
            PermMask::READ.union(PermMask::STREAM),
            InferenceScope::RemoteLlm,
        ))
        .unwrap();
    assert_eq!(fed.auth_tier(), 1);
    assert_eq!(fed.provider_slot(), 3);
    assert_eq!(fed.principal_uid(), Some(uid(0x8000_0001)));
    service.create_session(Some(&fed), "fed").unwrap();
    let fed_turn = service.submit_prompt(Some(&fed), "fed", b"hi", 1).unwrap();
    assert_eq!(fed_turn.policy_seq, 9);
    assert_eq!(
        service.list_sessions(Some(&fed)).unwrap()[0].owner.principal_uid,
        Some(uid(0x8000_0001))
    );
}

#[test]
fn anonymous_sessions_are_isolated_and_bounded() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let mut service = GuardedInference::new(BRIDGE_KEY, InferenceLimits::default());
    let admin = member_cap(&bridge, 1000, 1, admin_perms());
    service.load_model(Some(&admin), "demo").unwrap();
    let anon = anon_cap(&bridge, PermMask::READ.union(PermMask::STREAM));
    service.create_session(Some(&anon), "anonchat").unwrap();
    assert!(service.submit_prompt(Some(&anon), "anonchat", b"hi", 1).is_ok());
    assert_eq!(service.list_sessions(Some(&anon)).unwrap().len(), 1);
    assert_eq!(service.list_sessions(Some(&admin)).unwrap().len(), 0);
    assert_eq!(service.list_sessions(Some(&anon)).unwrap()[0].owner.principal_uid, None);
    assert_eq!(
        service.list_sessions(Some(&anon)).unwrap()[0].owner.auth_tier,
        AuthTier::Anonymous
    );
    assert_eq!(service.read_output(Some(&anon), "anonchat"), Ok(4));
    assert_eq!(service.read_output(Some(&admin), "anonchat"), Err(GuardrailError::SessionNotFound));
    assert_eq!(service.reset_sessions(Some(&anon)).unwrap(), 1);
    assert_eq!(service.total_session_count(), 0);
}


#[test]
fn capability_wire_form_is_full_width_and_rejects_tamper_or_old_layout() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let member = member_cap(&bridge, 4_294_967_297, 4_294_967_297, admin_perms());
    let bytes = member.to_bytes();
    assert_eq!(bytes.len(), 48);
    let decoded = bridge.decode(&bytes).expect("compact capability decodes");
    assert_eq!(decoded, member);
    assert_eq!(PrincipalCapability::from_bytes(&bytes).unwrap(), member);
    let mut tampered = bytes;
    tampered[47] ^= 1;
    assert_eq!(bridge.decode(&tampered), Err(GuardrailError::InvalidCapability));
    assert_eq!(
        SealedTransportBridge::new([0x11; 32]).decode(&bytes),
        Err(GuardrailError::InvalidCapability)
    );

    // Pin the canonical claim/MAC layout independently of the helper.
    let claims = member.claims();
    let mut canonical = [0u8; 32];
    canonical[0..2].copy_from_slice(&claims.provider_slot.to_le_bytes());
    canonical[2] = claims.auth_tier.as_u8();
    canonical[3] = claims.scope as u8;
    canonical[4..12].copy_from_slice(&claims.principal_uid.unwrap().get().to_le_bytes());
    canonical[12..20].copy_from_slice(&claims.mapped_uid.unwrap().get().to_le_bytes());
    canonical[20..22].copy_from_slice(&claims.scope_id.to_le_bytes());
    canonical[22..24].copy_from_slice(&claims.perm_mask.to_le_bytes());
    canonical[24..32].copy_from_slice(&claims.policy_seq.to_le_bytes());
    assert_eq!(&bytes[..32], &canonical);
    let mut hasher = crypto::mac::Blake3::new_keyed(&BRIDGE_KEY);
    hasher.update(b"r9 infer principal capability bridge\0");
    hasher.update(&canonical);
    let digest = hasher.finalize();
    assert_eq!(&bytes[32..], &digest[..16]);

    // Unknown tiers and reserved identity encodings are rejected.
    let mut bad_tier = bytes;
    bad_tier[2] = 3;
    assert_eq!(
        PrincipalCapability::from_bytes(&bad_tier),
        Err(GuardrailError::InvalidIdentity)
    );
    let mut anonymous = anon_cap(&bridge, PermMask::READ).to_bytes();
    anonymous[4..12].copy_from_slice(&1u64.to_le_bytes());
    assert_eq!(
        PrincipalCapability::from_bytes(&anonymous),
        Err(GuardrailError::InvalidIdentity)
    );
}
