//! Fossil policy enforcement: stacked roles, subtree overrides,
//! explicit deny precedence, federated UID isolation, Tier-0 anonymous
//! scope and live policy reload fencing of open handles.

#![forbid(unsafe_code)]

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, Domain, Gid, IssuerId, KeyId, RootPin, Uid,
};
use crypto::mac::Blake3;
use ds::idset64::IdSet64;
use ds::tpht::store::BoxedStore;
use fossil::FossilError;
use fossil::fs::{Fs, FsOptions};
use fossil::rbac::{RbacCaller, RbacEnforcer};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    ClaimRecord, DecodedPolicy, PermMask, PolicyTables, PrincipalRecord, ProjectionRecord,
    ProviderRecord, RbacError, ScopeMode, ScopeRecord, ScopeRuleEntry, SigningParams,
    UserScopeOverride, decode_and_verify, encode_signed_policy,
};
use venti::blockdev::SparseDevice;
use venti::index::WORDS;
use venti::tag::BLOCK_SIZE;

const DOMAIN: &str = "lab.r9";
const PARTNER: &str = "partner.r9";
const SEED: [u8; 32] = [0x42; 32];
const DIRECTORY_SEQ: u64 = 11;
const ANON_ROLE: u16 = 4;
const MIB: u64 = 1024 * 1024;
const USERS: &[u8] = b"1001:eng::\n1002:guarded::\n1003:lead::\n1004:overridden::\n2001:fed::\n2002:fedclaim::\ng64:team::\ng65:other::\n";
const FLAG_EXPLICIT: u16 = 1;

type TestFs = Fs<SparseDevice, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions { budget_bytes: 64 * MIB, cache_bytes: 4 * BLOCK_SIZE }
}

fn new_fs() -> TestFs {
    Fs::format(SparseDevice::new(64 * MIB), options()).expect("the filesystem formats")
}

fn loopback_hash(name: &str) -> [u8; 16] {
    Domain::from_name(name).0
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn directory() -> VerifiedDirectory<'static> {
    let pin = pin();
    let sig = directory::sign(&pin, DIRECTORY_SEQ, USERS, &SEED).unwrap();
    VerifiedDirectory::verify(&sig, USERS, &pin, DIRECTORY_SEQ).unwrap()
}

fn sign_tables(tables: &PolicyTables, seq: u64) -> Vec<u8> {
    let directory = directory();
    encode_signed_policy(
        &DalekEd25519,
        &SEED,
        tables,
        &directory,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .expect("policy encodes")
}

fn verify_bytes(bytes: &[u8], seq: u64, epoch: u16) -> Result<DecodedPolicy, RbacError> {
    let pin = pin();
    let directory = directory();
    decode_and_verify(
        &DalekEd25519,
        bytes,
        &pin.domain.0,
        seq,
        epoch,
        &pin,
        &directory,
    )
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
    let domain_hash = loopback_hash(DOMAIN);
    let read_stat_rule = |scope_id| ScopeRuleEntry {
        scope_id,
        role_id: 0,
        allow: read_stat,
        guard_deny: PermMask::EMPTY,
    };
    let rule = |scope_id, role_id, allow, guard_deny| ScopeRuleEntry {
        scope_id,
        role_id,
        allow,
        guard_deny,
    };
    PolicyTables {
        domain_hash,
        anon_perm_ceiling: read_stat,
        anon_role: Some(ANON_ROLE),
        providers: vec![
            ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: set(&[]),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 300,
            },
            ProviderRecord {
                provider_slot: 1,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: loopback_hash(PARTNER),
                group_ceiling: set(&[64, 65]),
                allowed_perm_ceiling: read_stat,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 300,
            },
        ],
        claims: vec![ClaimRecord {
            provider_slot: 1,
            role_id: 1,
            gid: Gid(64),
            required: set(&[]),
        }],
        scopes: vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_owned(),
                path_hash64: scope_path_hash64(&domain_hash, "/"),
                scope_mode: ScopeMode::PosixGroupSet,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 1,
                parent_scope_id: 0,
                canon_path: "/team".to_owned(),
                path_hash64: scope_path_hash64(&domain_hash, "/team"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 1,
                canon_path: "/team/frozen".to_owned(),
                path_hash64: scope_path_hash64(&domain_hash, "/team/frozen"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 3,
                parent_scope_id: 0,
                canon_path: "/public".to_owned(),
                path_hash64: scope_path_hash64(&domain_hash, "/public"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ],
        scope_role_rules: vec![
            read_stat_rule(0),
            read_stat_rule(1),
            rule(0, 1, read_stat, PermMask::EMPTY),
            rule(1, 1, eng_allow(stage), PermMask::EMPTY),
            rule(2, 1, read_stat, PermMask::EMPTY),
            rule(0, 2, read_stat, PermMask::EMPTY),
            rule(1, 2, read_stat, PermMask::EMPTY),
            rule(2, 2, write_stat, PermMask::EMPTY),
            rule(0, 3, PermMask::EMPTY, PermMask::EMPTY),
            rule(1, 3, read_stat, PermMask::WRITE.union(PermMask::CREATE)),
            rule(0, ANON_ROLE, PermMask::WALK, PermMask::EMPTY),
            rule(
                3,
                ANON_ROLE,
                PermMask::WALK
                    .union(PermMask::READ)
                    .union(PermMask::WRITE)
                    .union(PermMask::STAT),
                PermMask::EMPTY,
            ),
        ],
        principals: vec![
            PrincipalRecord {
                provider_slot: 0,
                flags: FLAG_EXPLICIT,
                uid: uid(1001),
                mapped_uid: uid(1001),
                projected_groups: set(&[]),
                active_roles: vec![1],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 0,
                flags: FLAG_EXPLICIT,
                uid: uid(1002),
                mapped_uid: uid(1002),
                projected_groups: set(&[]),
                active_roles: vec![1, 3],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 0,
                flags: FLAG_EXPLICIT,
                uid: uid(1003),
                mapped_uid: uid(1003),
                projected_groups: set(&[]),
                active_roles: vec![2],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 0,
                flags: FLAG_EXPLICIT,
                uid: uid(1004),
                mapped_uid: uid(1004),
                projected_groups: set(&[]),
                active_roles: vec![1],
                overrides: vec![UserScopeOverride {
                    scope_id: 1,
                    allow: PermMask::CREATE,
                    deny: PermMask::WRITE,
                }],
            },
            PrincipalRecord {
                provider_slot: 1,
                flags: FLAG_EXPLICIT,
                uid: uid(4011),
                mapped_uid: uid(2001),
                projected_groups: set(&[64]),
                active_roles: vec![1],
                overrides: Vec::new(),
            },
            PrincipalRecord {
                provider_slot: 1,
                flags: 0,
                uid: uid(4012),
                mapped_uid: uid(2002),
                projected_groups: set(&[64]),
                active_roles: Vec::new(),
                overrides: Vec::new(),
            },
        ],
        projections: vec![ProjectionRecord {
            provider_slot: 1,
            origin_gid: Gid(64),
            serving_gid: Gid(64),
        }],
        quota: r9_rbac::quota::QuotaPolicy::default(),
    }
}

fn policy(seq: u64, stage: u8) -> DecodedPolicy {
    let bytes = sign_tables(&tables(stage), seq);
    verify_bytes(&bytes, seq, 1).expect("policy verifies")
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
    let eng = RbacCaller::native(uid(1001));
    let guarded = RbacCaller::native(uid(1002));
    let lead = RbacCaller::native(uid(1003));

    let team = fs.rbac().unwrap().effective_perms(&eng, b"/team").unwrap();
    assert!(team.contains(PermMask::READ));
    assert!(team.contains(PermMask::WRITE));
    assert!(team.contains(PermMask::CREATE));

    // The frozen child scope overrides the parent: read only for eng.
    let frozen = fs.rbac().unwrap().effective_perms(&eng, b"/team/frozen").unwrap();
    assert!(frozen.contains(PermMask::READ));
    assert!(!frozen.contains(PermMask::WRITE));

    // tapeout_lead stacks a child-specific write grant on the same scope.
    let lead_frozen = fs.rbac().unwrap().effective_perms(&lead, b"/team/frozen").unwrap();
    assert!(lead_frozen.contains(PermMask::WRITE));
    assert!(lead_frozen.contains(PermMask::REMOVE));

    // legal_freeze_hold guardrail deny removes write/create despite eng.
    let guarded_team = fs.rbac().unwrap().effective_perms(&guarded, b"/team").unwrap();
    assert!(guarded_team.contains(PermMask::READ));
    assert!(!guarded_team.contains(PermMask::WRITE));
    assert!(!guarded_team.contains(PermMask::CREATE));
    assert_eq!(fs.write_as(guarded.clone(), b"/team/report", 0, b"x"), Err(FossilError::PermissionDenied));
    assert_eq!(fs.read_as(guarded.clone(), b"/team/report", 0, &mut [0u8; 8]).unwrap(), 5);
}

#[test]
fn subtree_override_and_explicit_user_deny_precede_role_allow() {
    let mut fs = prepared(1);
    let eng = RbacCaller::native(uid(1001));
    let overridden = RbacCaller::native(uid(1004));

    // UserDeny beats the role's write grant; UserAllow adds CREATE.
    let perms = fs.rbac().unwrap().effective_perms(&overridden, b"/team").unwrap();
    assert!(perms.contains(PermMask::READ));
    assert!(perms.contains(PermMask::CREATE));
    assert!(!perms.contains(PermMask::WRITE));
    assert_eq!(
        fs.write_as(overridden.clone(), b"/team/report", 0, b"x"),
        Err(FossilError::PermissionDenied)
    );
    fs.create_as(overridden.clone(), b"/team/allowed").expect("the direct allow permits create");

    // The same user still has eng's read-only view of the frozen subtree.
    assert_eq!(fs.write_as(eng.clone(), b"/team/frozen/gds", 0, b"x"), Err(FossilError::PermissionDenied));
    assert_eq_read(&mut fs, eng.clone(), b"/team/frozen/gds", b"frozen");

    // A role grant cannot widen the child scope from the parent.
    let frozen = fs.rbac().unwrap().effective_perms(&eng, b"/team/frozen").unwrap();
    assert!(!frozen.contains(PermMask::CREATE));
}

fn assert_eq_read(fs: &mut TestFs, caller: RbacCaller, path: &[u8], expected: &[u8]) {
    let mut buf = vec![0u8; expected.len()];
    let n = fs.read_as(caller, path, 0, &mut buf).expect("read");
    assert_eq!(&buf[..n], expected);
}

#[test]
fn federated_principals_are_isolated_and_bounded_by_the_provider_ceiling() {
    let mut fs = prepared(1);
    let federated = RbacCaller::federated(1, uid(4011), set(&[]));
    let perms = fs.rbac().unwrap().effective_perms(&federated, b"/team").unwrap();
    assert!(perms.contains(PermMask::READ));
    assert!(!perms.contains(PermMask::WRITE), "provider ceiling strips write");
    assert_eq!(
        fs.write_as(federated.clone(), b"/team/report", 0, b"x"),
        Err(FossilError::PermissionDenied)
    );
    assert_eq_read(&mut fs, federated, b"/team/report", b"hello");

    // A foreign UID with no principal row is denied and never matched by a
    // bare local UID or mapped UID first-match lookup.
    let unknown = RbacCaller::federated(1, uid(9999), set(&[64]));
    assert_eq!(fs.lookup_as(unknown, b"/team/report"), Err(FossilError::PermissionDenied));
    let same_numeric_local = RbacCaller::native(uid(4011));
    assert_eq!(
        fs.lookup_as(same_numeric_local, b"/team/report"),
        Err(FossilError::PermissionDenied)
    );
    let wrong_slot = RbacCaller::federated(0, uid(4011), set(&[64]));
    assert_eq!(fs.lookup_as(wrong_slot, b"/team/report"), Err(FossilError::PermissionDenied));

    // A group claim maps role 1 from the projected full-width serving group set
    // and still ends at the provider ceiling.
    let claimed = RbacCaller::federated(1, uid(4012), set(&[64]));
    let claimed_perms = fs.rbac().unwrap().effective_perms(&claimed, b"/team").unwrap();
    assert!(claimed_perms.contains(PermMask::READ));
    assert!(!claimed_perms.contains(PermMask::WRITE));
    let unclaimed = RbacCaller::federated(1, uid(4012), set(&[]));
    assert_eq!(
        fs.lookup_as(unclaimed, b"/team/report"),
        Err(FossilError::PermissionDenied)
    );
}

#[test]
fn anonymous_tier0_is_read_only_even_when_the_role_asks_for_write() {
    let mut fs = prepared(1);
    let anon = RbacCaller::anonymous();
    let perms = fs.rbac().unwrap().effective_perms(&anon, b"/public").unwrap();
    assert!(perms.contains(PermMask::READ));
    assert!(!perms.contains(PermMask::WRITE), "the Tier-0 ceiling strips write");
    assert!(!perms.contains(PermMask::CREATE));
    assert_eq!(fs.read_as(anon.clone(), b"/public/readme", 0, &mut [0u8; 16]).unwrap(), 6);
    assert_eq!(fs.write_as(anon.clone(), b"/public/readme", 0, b"x"), Err(FossilError::PermissionDenied));
    assert_eq!(fs.create_as(anon.clone(), b"/public/new"), Err(FossilError::PermissionDenied));
    // Anonymous cannot see the private team subtree.
    assert_eq!(fs.lookup_as(anon.clone(), b"/team/report"), Err(FossilError::PermissionDenied));
}

#[test]
fn live_policy_reload_fences_open_handles_without_reconnect() {
    let mut fs = prepared(1);
    let eng = RbacCaller::native(uid(1001));
    let mut reader = fs.open_as(eng.clone(), b"/team/report", PermMask::READ).expect("read handle");
    let mut writer = fs.open_as(eng.clone(), b"/team/report", PermMask::WRITE).expect("write handle");
    assert_eq!(fs.read_open_as(&mut reader, 0, &mut [0u8; 5]).unwrap(), 5);
    fs.write_open_as(&mut writer, 0, b"HELLO").expect("write before the swap");
    assert_eq!(fs.rbac_policy_gen(), Some(1));

    // Stage 2 withdraws WRITE but keeps READ.
    fs.install_rbac_policy(policy(2, 2)).expect("policy advances");
    assert_eq!(fs.rbac_policy_gen(), Some(2));
    assert_eq!(fs.write_open_as(&mut writer, 0, b"nope"), Err(FossilError::PermissionDenied));
    assert_eq!(fs.read_open_as(&mut reader, 0, &mut [0u8; 5]).unwrap(), 5);
    assert_eq!(fs.write_as(eng.clone(), b"/team/report", 0, b"nope"), Err(FossilError::PermissionDenied));
    // A fresh handle cannot be opened for the withdrawn bit either.
    assert!(matches!(
        fs.open_as(eng.clone(), b"/team/report", PermMask::WRITE),
        Err(FossilError::PermissionDenied)
    ));

    // Stage 3 withdraws READ; the already-open read handle fails in place.
    fs.install_rbac_policy(policy(3, 3)).expect("policy advances again");
    assert_eq!(fs.rbac_policy_gen(), Some(3));
    assert_eq!(fs.read_open_as(&mut reader, 0, &mut [0u8; 5]), Err(FossilError::PermissionDenied));
    assert_eq!(
        fs.read_as(eng.clone(), b"/team/report", 0, &mut [0u8; 5]),
        Err(FossilError::PermissionDenied)
    );
    // STAT still works, so the path remains visible without data leakage.
    assert_eq!(fs.lookup_as(eng.clone(), b"/team/report").unwrap().size, 5);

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
    fs.write_as(RbacCaller::native(uid(1)), b"/plain", 0, b"data").unwrap();
    let mut handle = fs
        .open_as(RbacCaller::native(uid(1)), b"/plain", PermMask::READ.union(PermMask::WRITE))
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

    let eng = RbacCaller::native(uid(1001));
    // Open a handle BEFORE attaching RBAC (unrestricted handle has scope_id = 0),
    // then attach policy(1, 1) where `/` is read-only for eng while `/team` is writable,
    // and `/team/frozen/gds` is read-only.
    fs.mkdir(b"/team/frozen").unwrap();
    fs.create(b"/team/frozen/gds").unwrap();
    let mut pre_rbac_frozen =
        fs.open_as(eng.clone(), b"/team/frozen/gds", PermMask::WRITE).expect("pre-rbac open");

    fs.attach_rbac(policy(1, 1));
    assert_eq!(
        fs.write_open_as(&mut pre_rbac_frozen, 0, b"nope"),
        Err(FossilError::PermissionDenied),
        "pre-RBAC handle must resolve its real path scope on first policy fence"
    );

    // Open `/team/sub/doc` for WRITE while `/team/sub` inherits `/team` (scope 1).
    let mut sub_writer = fs.open_as(eng.clone(), b"/team/sub/doc", PermMask::WRITE).expect("open sub/doc");
    fs.write_open_as(&mut sub_writer, 0, b"ok").expect("write under /team scope");

    // Policy v2 adds a narrower `/team/sub` scope (read-only for role 1) while `/team` stays writable.
    let mut narrowed = tables(1);
    let read_stat = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    narrowed.scopes.push(ScopeRecord {
        scope_id: 4,
        parent_scope_id: 1,
        canon_path: "/team/sub".to_owned(),
        path_hash64: scope_path_hash64(&loopback_hash(DOMAIN), "/team/sub"),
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
    let v2_bytes = sign_tables(&narrowed, 2);
    let v2 = verify_bytes(&v2_bytes, 2, 1).unwrap();
    fs.install_rbac_policy(v2).unwrap();
    assert_eq!(
        fs.write_open_as(&mut sub_writer, 0, b"blocked"),
        Err(FossilError::PermissionDenied),
        "open handle must re-resolve into newly introduced child scope"
    );

    // Open `/team/frozen/gds` for READ, then withdraw WALK on ancestor `/team` in policy v3.
    fs.write(b"/team/frozen/gds", 0, b"frozen").unwrap();
    let mut frozen_reader =
        fs.open_as(eng.clone(), b"/team/frozen/gds", PermMask::READ).expect("open frozen for read");
    assert_eq!(fs.read_open_as(&mut frozen_reader, 0, &mut [0u8; 6]).unwrap(), 6);

    let mut walk_revoked = narrowed;
    for rule in &mut walk_revoked.scope_role_rules {
        if rule.scope_id == 1 && rule.role_id == 1 {
            rule.guard_deny = PermMask::WALK;
        }
    }
    let v3_bytes = sign_tables(&walk_revoked, 3);
    let v3 = verify_bytes(&v3_bytes, 3, 1).unwrap();
    fs.install_rbac_policy(v3).unwrap();
    assert_eq!(
        fs.read_open_as(&mut frozen_reader, 0, &mut [0u8; 6]),
        Err(FossilError::PermissionDenied),
        "withdrawing WALK on an ancestor scope must fence descendant open handles"
    );
}


#[test]
fn canonical_decoder_rejects_old_rbac_formats_labels_and_masks() {
    let bytes = sign_tables(&tables(1), 1);
    let resign = |image: &mut [u8], label: &[u8]| {
        let digest = r9_rbac::body_digest(&image[r9_rbac::RBAC_HEADER_LEN..]);
        image[112..144].copy_from_slice(&digest);
        let sig = crypto::key::Ed25519Signer::sign(
            &DalekEd25519,
            &SEED,
            label,
            &image[..144],
        );
        image[144..208].copy_from_slice(&sig);
    };

    let mut old_magic = bytes.clone();
    old_magic[..8].copy_from_slice(b"R9RBAC01");
    assert_eq!(
        verify_bytes(&old_magic, 1, 1).err(),
        Some(RbacError::BadMagicOrVersion)
    );
    for version in [1u16, 2u16] {
        let mut versioned = bytes.clone();
        versioned[8..10].copy_from_slice(&version.to_le_bytes());
        assert_eq!(
            verify_bytes(&versioned, 1, 1).err(),
            Some(RbacError::BadMagicOrVersion)
        );
    }

    let mut old_body_label = bytes.clone();
    let mut hasher = Blake3::new();
    hasher.update(b"r9 rbac body v1");
    hasher.update(&old_body_label[r9_rbac::RBAC_HEADER_LEN..]);
    old_body_label[112..144].copy_from_slice(&hasher.finalize());
    let body_sig = DalekEd25519.sign(&SEED, r9_rbac::RBAC_SIG_DOMAIN, &old_body_label[..144]);
    old_body_label[144..208].copy_from_slice(&body_sig);
    assert_eq!(
        verify_bytes(&old_body_label, 1, 1).err(),
        Some(RbacError::BodyDigestMismatch)
    );

    let mut old_sig_label = bytes.clone();
    let canonical_body = r9_rbac::body_digest(&old_sig_label[r9_rbac::RBAC_HEADER_LEN..]);
    old_sig_label[112..144].copy_from_slice(&canonical_body);
    let old_sig = DalekEd25519.sign(&SEED, b"r9 rbac hdr sig", &old_sig_label[..144]);
    old_sig_label[144..208].copy_from_slice(&old_sig);
    assert_eq!(
        verify_bytes(&old_sig_label, 1, 1).err(),
        Some(RbacError::InvalidSignature)
    );

    let arena = bytes
        .windows(8)
        .position(|window| window == b"R9GROUP\0")
        .expect("canonical directory block");
    let mut old_directory = bytes.clone();
    old_directory[arena..arena + 8].copy_from_slice(b"R9GROUP1");
    resign(&mut old_directory, r9_rbac::RBAC_SIG_DOMAIN);
    assert_eq!(
        verify_bytes(&old_directory, 1, 1).err(),
        Some(RbacError::InvalidDirectory)
    );

    // The first scope record follows the provider and claim sections.
    let scope_at = 208 + 2 * 48 + 24;
    let mut old_scope_label = bytes.clone();
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&loopback_hash(DOMAIN));
    key[16..].copy_from_slice(b"r9 rbac scope v1");
    let mut scope_hasher = Blake3::new_keyed(&key);
    scope_hasher.update(b"r9 scope tpht");
    scope_hasher.update(b"/");
    let digest = scope_hasher.finalize();
    old_scope_label[scope_at..scope_at + 8].copy_from_slice(&digest[..8]);
    resign(&mut old_scope_label, r9_rbac::RBAC_SIG_DOMAIN);
    assert_eq!(
        verify_bytes(&old_scope_label, 1, 1).err(),
        Some(RbacError::InvalidRecord)
    );
}
