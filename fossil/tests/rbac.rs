//! R9-RBAC-01 enforcement in fossil: stacked roles, subtree overrides,
//! explicit deny precedence, federated UID isolation, Tier-0 anonymous
//! scope and live policy reload fencing of open handles.

#![forbid(unsafe_code)]

use crypto::cert::{DalekEd25519, Ed25519Signer, hash_auth_domain};
use ds::tpht::store::BoxedStore;
use fossil::FossilError;
use fossil::fs::{Fs, FsOptions};
use fossil::rbac::{RbacCaller, RbacEnforcer};
use r9_rbac::{
    ANON_ROLE_ID, ClaimMapRecord, DecodedPolicy, PermMask, PolicyTables, PrincipalRecord,
    ProviderRecord, ScopeMode, ScopeRecord, ScopeRuleEntry, SigningParams, UserScopeOverride,
    decode_and_verify, encode_signed_policy,
};
use venti::blockdev::SparseDevice;
use venti::index::WORDS;
use venti::tag::BLOCK_SIZE;

const DOMAIN: &str = "lab.r9";
const MIB: u64 = 1024 * 1024;

type TestFs = Fs<SparseDevice, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions { budget_bytes: 64 * MIB, cache_bytes: 4 * BLOCK_SIZE }
}

fn new_fs() -> TestFs {
    Fs::format(SparseDevice::new(64 * MIB), options()).expect("the filesystem formats")
}

fn loopback_hash(name: &str) -> [u8; 16] {
    hash_auth_domain(name)
}

fn eng_allow(stage: u8) -> PermMask {
    match stage {
        1 => PermMask::WALK
            .union(PermMask::READ)
            .union(PermMask::WRITE)
            .union(PermMask::CREATE)
            .union(PermMask::REMOVE)
            .union(PermMask::STAT),
        2 => PermMask::WALK
            .union(PermMask::READ)
            .union(PermMask::CREATE)
            .union(PermMask::REMOVE)
            .union(PermMask::STAT),
        _ => PermMask::WALK.union(PermMask::STAT),
    }
}

fn tables(stage: u8) -> PolicyTables {
    let read_stat = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    let write_stat = PermMask::WALK
        .union(PermMask::READ)
        .union(PermMask::WRITE)
        .union(PermMask::CREATE)
        .union(PermMask::REMOVE)
        .union(PermMask::STAT);
    PolicyTables {
        domain_hash: loopback_hash(DOMAIN),
        anon_perm_ceiling: read_stat,
        providers: vec![
            ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: loopback_hash(DOMAIN),
                allowed_groups64_ceiling: u64::MAX,
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 300,
            },
            ProviderRecord {
                provider_slot: 1,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: loopback_hash("partner.r9"),
                allowed_groups64_ceiling: 0x3000,
                allowed_perm_ceiling: read_stat,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 300,
            },
        ],
        claim_maps: vec![ClaimMapRecord {
            provider_slot: 1,
            claim_bit_index: 0,
            required_mask: 1,
            role_id: 1,
        }],
        scopes: vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_owned(),
                path_hash64: 0x101,
                scope_mode: ScopeMode::LegacyGroups64,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 1,
                parent_scope_id: 0,
                canon_path: "/team".to_owned(),
                path_hash64: 0x102,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 1,
                canon_path: "/team/frozen".to_owned(),
                path_hash64: 0x103,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 3,
                parent_scope_id: 0,
                canon_path: "/public".to_owned(),
                path_hash64: 0x104,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ],
        scope_role_rules: vec![
            // base role: only traversal and read on the root/team.
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 0,
                allow: read_stat,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 0,
                allow: read_stat,
                guard_deny: PermMask::EMPTY,
            },
            // eng: the stacked child roles; stage 1 grants write.
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 1,
                allow: read_stat,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 1,
                allow: eng_allow(stage),
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 2,
                role_id: 1,
                allow: read_stat,
                guard_deny: PermMask::EMPTY,
            },
            // tapeout lead: write on the frozen enclave.
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 2,
                allow: read_stat,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 2,
                allow: read_stat,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 2,
                role_id: 2,
                allow: write_stat,
                guard_deny: PermMask::EMPTY,
            },
            // legal_freeze_hold: a guardrail deny across concurrent roles.
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 3,
                allow: PermMask::EMPTY,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 3,
                allow: read_stat,
                guard_deny: PermMask::WRITE.union(PermMask::CREATE),
            },
            // Tier 0: the role may ask for write; the anonymous ceiling strips it.
            ScopeRuleEntry {
                scope_id: 0,
                role_id: ANON_ROLE_ID,
                allow: PermMask::WALK,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 3,
                role_id: ANON_ROLE_ID,
                allow: PermMask::WALK
                    .union(PermMask::READ)
                    .union(PermMask::WRITE)
                    .union(PermMask::STAT),
                guard_deny: PermMask::EMPTY,
            },
        ],
        principals: vec![
            PrincipalRecord {
                provider_slot: 0,
                flags: 0,
                principal_uid: 1001,
                mapped_local_uid: 1001,
                projected_groups64: 0,
                active_roles: vec![1],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 0,
                flags: 0,
                principal_uid: 1002,
                mapped_local_uid: 1002,
                projected_groups64: 0,
                active_roles: vec![1, 3],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 0,
                flags: 0,
                principal_uid: 1003,
                mapped_local_uid: 1003,
                projected_groups64: 0,
                active_roles: vec![2],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 0,
                flags: 0,
                principal_uid: 1004,
                mapped_local_uid: 1004,
                projected_groups64: 0,
                active_roles: vec![1],
                overrides: vec![UserScopeOverride {
                    scope_id: 1,
                    allow: PermMask::CREATE,
                    deny: PermMask::WRITE,
                }],
            },
            PrincipalRecord {
                provider_slot: 1,
                flags: 0,
                principal_uid: 4011,
                mapped_local_uid: 0x8000_1234,
                projected_groups64: 0,
                active_roles: vec![1],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 1,
                flags: 0,
                principal_uid: 4012,
                mapped_local_uid: 0x8000_5678,
                projected_groups64: 0,
                active_roles: Vec::new(),
                overrides: Vec::new(),
            },
        ],
    }
}

fn policy(seq: u64, stage: u8) -> DecodedPolicy {
    let tables = tables(stage);
    let seed = [0x42u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let bytes = encode_signed_policy(
        &DalekEd25519,
        &seed,
        &tables,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .expect("policy encodes");
    decode_and_verify(&DalekEd25519, &bytes, &tables.domain_hash, seq, |kid| {
        (kid == 1).then_some(pubkey)
    })
    .expect("policy verifies")
}

fn prepared(stage: u8) -> TestFs {
    let mut fs = new_fs();
    fs.mkdir(b"/team").unwrap();
    fs.mkdir(b"/team/frozen").unwrap();
    fs.mkdir(b"/public").unwrap();
    fs.create(b"/team/report").unwrap();
    fs.write(b"/team/report", 0, b"hello").unwrap();
    fs.create(b"/team/frozen/gds").unwrap();
    fs.write(b"/team/frozen/gds", 0, b"frozen").unwrap();
    fs.create(b"/public/readme").unwrap();
    fs.write(b"/public/readme", 0, b"public").unwrap();
    fs.attach_rbac(policy(1, stage));
    fs
}

#[test]
fn stacked_roles_union_and_guardrail_deny_wins_across_concurrent_roles() {
    let mut fs = prepared(1);
    let eng = RbacCaller::native(1001);
    let guarded = RbacCaller::native(1002);
    let lead = RbacCaller::native(1003);

    let team = fs.rbac().unwrap().effective_perms(eng, b"/team").unwrap();
    assert!(team.contains(PermMask::READ));
    assert!(team.contains(PermMask::WRITE));
    assert!(team.contains(PermMask::CREATE));

    // The frozen child scope overrides the parent: read only for eng.
    let frozen = fs.rbac().unwrap().effective_perms(eng, b"/team/frozen").unwrap();
    assert!(frozen.contains(PermMask::READ));
    assert!(!frozen.contains(PermMask::WRITE));

    // tapeout_lead stacks a child-specific write grant on the same scope.
    let lead_frozen = fs.rbac().unwrap().effective_perms(lead, b"/team/frozen").unwrap();
    assert!(lead_frozen.contains(PermMask::WRITE));
    assert!(lead_frozen.contains(PermMask::REMOVE));

    // legal_freeze_hold guardrail deny removes write/create despite eng.
    let guarded_team = fs.rbac().unwrap().effective_perms(guarded, b"/team").unwrap();
    assert!(guarded_team.contains(PermMask::READ));
    assert!(!guarded_team.contains(PermMask::WRITE));
    assert!(!guarded_team.contains(PermMask::CREATE));
    assert_eq!(fs.write_as(guarded, b"/team/report", 0, b"x"), Err(FossilError::PermissionDenied));
    assert_eq!(fs.read_as(guarded, b"/team/report", 0, &mut [0u8; 8]).unwrap(), 5);
}

#[test]
fn subtree_override_and_explicit_user_deny_precede_role_allow() {
    let mut fs = prepared(1);
    let eng = RbacCaller::native(1001);
    let overridden = RbacCaller::native(1004);

    // UserDeny beats the role's write grant; UserAllow adds CREATE.
    let perms = fs.rbac().unwrap().effective_perms(overridden, b"/team").unwrap();
    assert!(perms.contains(PermMask::READ));
    assert!(perms.contains(PermMask::CREATE));
    assert!(!perms.contains(PermMask::WRITE));
    assert_eq!(
        fs.write_as(overridden, b"/team/report", 0, b"x"),
        Err(FossilError::PermissionDenied)
    );
    fs.create_as(overridden, b"/team/allowed").expect("the direct allow permits create");

    // The same user still has eng's read-only view of the frozen subtree.
    assert_eq!(fs.write_as(eng, b"/team/frozen/gds", 0, b"x"), Err(FossilError::PermissionDenied));
    assert_eq_read(&mut fs, eng, b"/team/frozen/gds", b"frozen");

    // A role grant cannot widen the child scope from the parent.
    let frozen = fs.rbac().unwrap().effective_perms(eng, b"/team/frozen").unwrap();
    assert!(!frozen.contains(PermMask::CREATE));
}

fn assert_eq_read(fs: &mut TestFs, caller: RbacCaller, path: &[u8], expected: &[u8]) {
    let mut buf = vec![0u8; expected.len()];
    let n = fs.read_as(caller, path, 0, &mut buf).expect("read");
    assert_eq!(&buf[..n], expected);
}

#[test]
fn federated_uids_are_isolated_and_bounded_by_the_provider_ceiling() {
    let mut fs = prepared(1);
    let federated = RbacCaller::federated(0x8000_1234, 0);
    let perms = fs.rbac().unwrap().effective_perms(federated, b"/team").unwrap();
    assert!(perms.contains(PermMask::READ));
    assert!(!perms.contains(PermMask::WRITE), "provider ceiling strips write");
    assert_eq!(
        fs.write_as(federated, b"/team/report", 0, b"x"),
        Err(FossilError::PermissionDenied)
    );
    assert_eq_read(&mut fs, federated, b"/team/report", b"hello");

    // A federated UID with no principal row is denied, never mapped to uid 0.
    let unknown = RbacCaller::federated(0x8000_9999, 0);
    assert_eq!(fs.lookup_as(unknown, b"/team/report"), Err(FossilError::PermissionDenied));
    // The high-bit shape alone is not a native principal.
    let unmapped_native = RbacCaller::native(0x8000_9999);
    assert_eq!(fs.lookup_as(unmapped_native, b"/team/report"), Err(FossilError::PermissionDenied));

    // A claim-mapped role still ends at the provider ceiling.
    let claimed = RbacCaller::federated(0x8000_5678, 1);
    let claimed_perms = fs.rbac().unwrap().effective_perms(claimed, b"/team").unwrap();
    assert!(claimed_perms.contains(PermMask::READ));
    assert!(!claimed_perms.contains(PermMask::WRITE));
}

#[test]
fn anonymous_tier0_is_read_only_even_when_the_role_asks_for_write() {
    let mut fs = prepared(1);
    let anon = RbacCaller::anonymous();
    let perms = fs.rbac().unwrap().effective_perms(anon, b"/public").unwrap();
    assert!(perms.contains(PermMask::READ));
    assert!(!perms.contains(PermMask::WRITE), "the Tier-0 ceiling strips write");
    assert!(!perms.contains(PermMask::CREATE));
    assert_eq!(fs.read_as(anon, b"/public/readme", 0, &mut [0u8; 16]).unwrap(), 6);
    assert_eq!(fs.write_as(anon, b"/public/readme", 0, b"x"), Err(FossilError::PermissionDenied));
    assert_eq!(fs.create_as(anon, b"/public/new"), Err(FossilError::PermissionDenied));
    // Anonymous cannot see the private team subtree.
    assert_eq!(fs.lookup_as(anon, b"/team/report"), Err(FossilError::PermissionDenied));
}

#[test]
fn live_policy_reload_fences_open_handles_without_reconnect() {
    let mut fs = prepared(1);
    let eng = RbacCaller::native(1001);
    let mut reader = fs.open_as(eng, b"/team/report", PermMask::READ).expect("read handle");
    let mut writer = fs.open_as(eng, b"/team/report", PermMask::WRITE).expect("write handle");
    assert_eq!(fs.read_open_as(&mut reader, 0, &mut [0u8; 5]).unwrap(), 5);
    fs.write_open_as(&mut writer, 0, b"HELLO").expect("write before the swap");
    assert_eq!(fs.rbac_policy_gen(), Some(1));

    // Stage 2 withdraws WRITE but keeps READ.
    fs.install_rbac_policy(policy(2, 2)).expect("policy advances");
    assert_eq!(fs.rbac_policy_gen(), Some(2));
    assert_eq!(fs.write_open_as(&mut writer, 0, b"nope"), Err(FossilError::PermissionDenied));
    assert_eq!(fs.read_open_as(&mut reader, 0, &mut [0u8; 5]).unwrap(), 5);
    assert_eq!(fs.write_as(eng, b"/team/report", 0, b"nope"), Err(FossilError::PermissionDenied));
    // A fresh handle cannot be opened for the withdrawn bit either.
    assert!(matches!(
        fs.open_as(eng, b"/team/report", PermMask::WRITE),
        Err(FossilError::PermissionDenied)
    ));

    // Stage 3 withdraws READ; the already-open read handle fails in place.
    fs.install_rbac_policy(policy(3, 3)).expect("policy advances again");
    assert_eq!(fs.rbac_policy_gen(), Some(3));
    assert_eq!(fs.read_open_as(&mut reader, 0, &mut [0u8; 5]), Err(FossilError::PermissionDenied));
    assert_eq!(
        fs.read_as(eng, b"/team/report", 0, &mut [0u8; 5]),
        Err(FossilError::PermissionDenied)
    );
    // STAT still works, so the path remains visible without data leakage.
    assert_eq!(fs.lookup_as(eng, b"/team/report").unwrap().size, 5);

    // Anti-rollback: an older signed sequence is refused.
    assert_eq!(
        fs.install_rbac_policy(policy(1, 1)),
        Err(FossilError::StaleRbacPolicy { incoming: 1, active: 3 })
    );
}

#[test]
fn no_policy_keeps_existing_callers_unrestricted_and_detach_restores_it() {
    let mut fs = new_fs();
    fs.create(b"/plain").unwrap();
    fs.write_as(RbacCaller::native(0), b"/plain", 0, b"data").unwrap();
    let mut handle = fs
        .open_as(RbacCaller::native(0), b"/plain", PermMask::READ.union(PermMask::WRITE))
        .unwrap();
    fs.write_open_as(&mut handle, 0, b"more").unwrap();
    let mut buf = [0u8; 4];
    assert_eq!(fs.read_open_as(&mut handle, 0, &mut buf).unwrap(), 4);
    assert_eq!(&buf, b"more");

    fs.attach_rbac(policy(1, 1));
    assert_eq!(
        fs.lookup_as(RbacCaller::anonymous(), b"/plain"),
        Err(FossilError::PermissionDenied)
    );
    fs.detach_rbac();
    assert!(fs.lookup_as(RbacCaller::anonymous(), b"/plain").is_ok());
}

#[test]
fn enforcer_rejects_a_stale_swap_directly() {
    let mut enforcer = RbacEnforcer::new(policy(5, 1));
    assert_eq!(enforcer.policy_seq(), 5);
    assert_eq!(enforcer.generation(), 1);
    assert_eq!(
        enforcer.swap(policy(4, 1)),
        Err(FossilError::StaleRbacPolicy { incoming: 4, active: 5 })
    );
    assert_eq!(enforcer.swap(policy(6, 1)).unwrap(), 2);
}

#[test]
fn revalidate_rechecks_ancestor_walk_and_newly_narrowed_child_scopes() {
    let mut fs = new_fs();
    fs.mkdir(b"/team").unwrap();
    fs.mkdir(b"/team/sub").unwrap();
    fs.create(b"/team/sub/doc").unwrap();
    fs.write(b"/team/sub/doc", 0, b"init").unwrap();

    let eng = RbacCaller::native(1001);
    // Open a handle BEFORE attaching RBAC (unrestricted handle has scope_id = 0),
    // then attach policy(1, 1) where `/` is read-only for eng while `/team` is writable,
    // and `/team/frozen/gds` is read-only.
    fs.mkdir(b"/team/frozen").unwrap();
    fs.create(b"/team/frozen/gds").unwrap();
    let mut pre_rbac_frozen =
        fs.open_as(eng, b"/team/frozen/gds", PermMask::WRITE).expect("pre-rbac open");

    fs.attach_rbac(policy(1, 1));
    assert_eq!(
        fs.write_open_as(&mut pre_rbac_frozen, 0, b"nope"),
        Err(FossilError::PermissionDenied),
        "pre-RBAC handle must resolve its real path scope on first policy fence"
    );

    // Open `/team/sub/doc` for WRITE while `/team/sub` inherits `/team` (scope 1).
    let mut sub_writer = fs.open_as(eng, b"/team/sub/doc", PermMask::WRITE).expect("open sub/doc");
    fs.write_open_as(&mut sub_writer, 0, b"ok").expect("write under /team scope");

    // Policy v2 adds a narrower `/team/sub` scope (read-only for role 1) while `/team` stays writable.
    let mut narrowed = tables(1);
    let read_stat = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    narrowed.scopes.push(ScopeRecord {
        scope_id: 4,
        parent_scope_id: 1,
        canon_path: "/team/sub".to_owned(),
        path_hash64: 0x105,
        scope_mode: ScopeMode::ExplicitAcl,
        stateless_epoch: 1,
        flags: 0,
    });
    narrowed.scope_role_rules.push(ScopeRuleEntry {
        scope_id: 4,
        role_id: 1,
        allow: read_stat,
        guard_deny: PermMask::EMPTY,
    });
    let seed = [0x42u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let v2_bytes = encode_signed_policy(
        &DalekEd25519,
        &seed,
        &narrowed,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: 2,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .unwrap();
    let v2 = decode_and_verify(&DalekEd25519, &v2_bytes, &narrowed.domain_hash, 2, |kid| {
        (kid == 1).then_some(pubkey)
    })
    .unwrap();
    fs.install_rbac_policy(v2).unwrap();
    assert_eq!(
        fs.write_open_as(&mut sub_writer, 0, b"blocked"),
        Err(FossilError::PermissionDenied),
        "open handle must re-resolve into newly introduced child scope"
    );

    // Open `/team/frozen/gds` for READ, then withdraw WALK on ancestor `/team` in policy v3.
    fs.write(b"/team/frozen/gds", 0, b"frozen").unwrap();
    let mut frozen_reader =
        fs.open_as(eng, b"/team/frozen/gds", PermMask::READ).expect("open frozen for read");
    assert_eq!(fs.read_open_as(&mut frozen_reader, 0, &mut [0u8; 6]).unwrap(), 6);

    let mut walk_revoked = narrowed;
    for rule in &mut walk_revoked.scope_role_rules {
        if rule.scope_id == 1 && rule.role_id == 1 {
            rule.guard_deny = PermMask::WALK;
        }
    }
    let v3_bytes = encode_signed_policy(
        &DalekEd25519,
        &seed,
        &walk_revoked,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: 3,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .unwrap();
    let v3 = decode_and_verify(&DalekEd25519, &v3_bytes, &walk_revoked.domain_hash, 3, |kid| {
        (kid == 1).then_some(pubkey)
    })
    .unwrap();
    fs.install_rbac_policy(v3).unwrap();
    assert_eq!(
        fs.read_open_as(&mut frozen_reader, 0, &mut [0u8; 6]),
        Err(FossilError::PermissionDenied),
        "withdrawing WALK on an ancestor scope must fence descendant open handles"
    );
}
