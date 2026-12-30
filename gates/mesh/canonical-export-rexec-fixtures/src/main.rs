//! Host-side canonical export/rexec fixture provisioner.
//!
//! Generates fresh authority, witness, node, and client material for the
//! canonical two-guest export/rexec gate. Every private seed is generated
//! into the caller's private run directory; nothing is written to Nix, argv,
//! logs, documentation, or committed companion files. The output mirrors the
//! guest image layout under `<out>/is4/`.

use std::env;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::blake3_hash;
use ds::idset64::IdSet64;
use r9_identity_store::{
    Authorized, Pair, PolicyLimits, Publication, Store, Witness, verify_receipt,
};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    PermMask, PolicyTables, PrincipalRecord, ProviderRecord, QuotaBinding, QuotaBindingKind,
    QuotaPolicy, QuotaProfile, QuotaProfileId, ScopeMode, ScopeRecord, ScopeRuleEntry,
    SigningParams, encode_signed_policy,
};

mod driver;

const DOMAIN_DEFAULT: &str = "canonical.r9";
const UID: u64 = 9_007_199_254_740_993;
const IMP_UID: u64 = 9_007_199_254_740_995;
const USER: &str = "ada";
const IMP_USER: &str = "imp";
const GID_CPU_ACCESS: u64 = 0;
const GID_COMPUTE: u64 = 1;
const GID_IMPORT: u64 = 4;
const KID: u16 = 1;
const EPOCH: u16 = 2;
const FLOOR: u16 = 1;
const LIMITS: PolicyLimits = PolicyLimits {
    image_bytes: 64 << 10,
    referenced_bytes: 128 << 10,
    sets: GROUP_LIMITS,
};

fn random32() -> Result<[u8; 32], String> {
    for path in ["/dev/urandom", "#c/urandom"] {
        if let Ok(mut file) = fs::File::open(path) {
            let mut out = [0u8; 32];
            if file.read_exact(&mut out).is_ok() && out != [0u8; 32] {
                return Ok(out);
            }
        }
    }
    Err("no random source".to_string())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn group_set(ids: &[u64]) -> Result<IdSet64, String> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    IdSet64::from_sorted_unique(&ids).map_err(|e| format!("group set: {e:?}"))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_file(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

fn uid(value: u64) -> Result<Uid, String> {
    Uid::new(value).map_err(|_| format!("reserved uid {value}"))
}

fn serial(value: u64) -> Result<Serial, String> {
    Serial::new(value).map_err(|_| format!("zero serial {value}"))
}

fn issuer(value: [u8; 16], what: &str) -> Result<IssuerId, String> {
    IssuerId::new(value).map_err(|_| format!("zero {what}"))
}

struct Fixture {
    domain_name: String,
    domain: Domain,
    ca_seed: [u8; 32],
    ca_pub: [u8; 32],
    pin: RootPin,
    psk: [u8; 32],
    users: Vec<u8>,
    users_sig: [u8; directory::HEADER_LEN],
    node_cred: Vec<u8>,
    node_digest: [u8; 32],
    ada_cred: Vec<u8>,
    ada_leaf: CertificateRef,
    ada_import_cred: Vec<u8>,
    parent_cred: Vec<u8>,
    parent_authority: CertificateRef,
    imp_cred: Vec<u8>,
    server_seed: [u8; 32],
    ada_seed: [u8; 32],
    ada_import_seed: [u8; 32],
    parent_seed: [u8; 32],
    imp_seed: [u8; 32],
    witness_seed: [u8; 32],
    witness_pub: [u8; 32],
    policy_initial: Vec<u8>,
}

fn reconcile_seeds(f: &mut Fixture) -> Result<(), String> {
    if f.psk == [0u8; 32]
        || f.witness_pub == f.ca_pub
        || f.witness_pub == [0u8; 32]
        || f.ca_pub == [0u8; 32]
    {
        return Err("fixture seed invariant failed".to_string());
    }
    Ok(())
}

fn create_fixture(domain_name: &str) -> Result<Fixture, String> {
    let domain = Domain::from_name(domain_name);
    let ca_seed = random32()?;
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    let mut root_issuer_bytes = [0u8; 16];
    root_issuer_bytes.copy_from_slice(&random32()?[..16]);
    if root_issuer_bytes == [0u8; 16] {
        root_issuer_bytes[0] = 1;
    }
    let root_issuer = issuer(root_issuer_bytes, "root issuer")?;
    let pin = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id: root_issuer,
            kid: KeyId::new(KID).map_err(|_| "zero kid")?,
            ed25519_pub: ca_pub,
        },
    };
    let psk = random32()?;

    let server_seed = random32()?;
    let server_beacon = random32()?;
    let ada_seed = random32()?;
    let ada_beacon = random32()?;
    let ada_import_seed = random32()?;
    let ada_import_beacon = random32()?;
    let parent_seed = random32()?;
    let parent_beacon = random32()?;
    let imp_seed = random32()?;
    let imp_beacon = random32()?;
    let witness_seed = random32()?;
    let witness_pub = DalekEd25519.pubkey_from_seed(&witness_seed);

    let mut delegated_issuer_bytes = [0u8; 16];
    delegated_issuer_bytes.copy_from_slice(&random32()?[..16]);
    if delegated_issuer_bytes == [0u8; 16] || delegated_issuer_bytes == root_issuer_bytes {
        delegated_issuer_bytes[0] ^= 0x5a;
        if delegated_issuer_bytes == root_issuer_bytes {
            delegated_issuer_bytes[1] ^= 0x01;
        }
    }
    let delegated_issuer = issuer(delegated_issuer_bytes, "delegated issuer")?;
    let delegated_kid = 7u16;
    let delegated_seed = random32()?;
    let delegated_pub = DalekEd25519.pubkey_from_seed(&delegated_seed);

    let ada_groups = group_set(&[GID_CPU_ACCESS, GID_COMPUTE, GID_IMPORT])?;
    let imp_groups = group_set(&[GID_IMPORT])?;

    let cert_fields = |reference: CertificateRef,
                       issuer_kid: KeyId,
                       subject: Subject,
                       static_pub: [u8; 32],
                       beacon_pub: [u8; 32]|
     -> Result<CertificateFields, String> {
        Ok(CertificateFields {
            reference,
            issuer_kid,
            valid_from: 1,
            expires: 100,
            static_x25519_pub: static_pub,
            beacon_signing_pub: beacon_pub,
            subject,
        })
    };

    let root_ref = |serial_no: u64| -> Result<CertificateRef, String> {
        Ok(CertificateRef {
            domain,
            issuer_id: root_issuer,
            serial: serial(serial_no)?,
        })
    };

    let node_fields = cert_fields(
        root_ref(1)?,
        KeyId::new(KID).map_err(|_| "zero kid")?,
        Subject::Node,
        X25519.pubkey_from_secret(&server_seed),
        DalekEd25519.pubkey_from_seed(&server_beacon),
    )?;
    let node_cred = ParsedCredential::new(
        BundledCertificate::sign(node_fields, &IdSet64::new(), &ca_seed)
            .map_err(|e| format!("node credential: {e:?}"))?,
        None,
    )
    .map_err(|e| format!("node credential parse: {e:?}"))?
    .to_bytes()
    .map_err(|e| format!("node credential encode: {e:?}"))?;
    let node_digest = blake3_hash(&node_cred);

    let ada_fields = cert_fields(
        root_ref(2)?,
        KeyId::new(KID).map_err(|_| "zero kid")?,
        Subject::User(uid(UID)?),
        X25519.pubkey_from_secret(&ada_seed),
        DalekEd25519.pubkey_from_seed(&ada_beacon),
    )?;
    let ada_leaf = ada_fields.reference;
    let ada_cred = ParsedCredential::new(
        BundledCertificate::sign(ada_fields, &ada_groups, &ca_seed)
            .map_err(|e| format!("ada credential: {e:?}"))?,
        None,
    )
    .map_err(|e| format!("ada credential parse: {e:?}"))?
    .to_bytes()
    .map_err(|e| format!("ada credential encode: {e:?}"))?;

    let ada_import_fields = cert_fields(
        root_ref(6)?,
        KeyId::new(KID).map_err(|_| "zero kid")?,
        Subject::User(uid(UID)?),
        X25519.pubkey_from_secret(&ada_import_seed),
        DalekEd25519.pubkey_from_seed(&ada_import_beacon),
    )?;
    let ada_import_cred = ParsedCredential::new(
        BundledCertificate::sign(ada_import_fields, &imp_groups, &ca_seed)
            .map_err(|e| format!("ada import-only credential: {e:?}"))?,
        None,
    )
    .map_err(|e| format!("ada import-only credential parse: {e:?}"))?
    .to_bytes()
    .map_err(|e| format!("ada import-only credential encode: {e:?}"))?;

    let parent_subject_key = AuthorityKey {
        issuer_id: delegated_issuer,
        kid: KeyId::new(delegated_kid).map_err(|_| "zero delegated kid")?,
        ed25519_pub: delegated_pub,
    };
    let parent_fields = cert_fields(
        root_ref(3)?,
        KeyId::new(KID).map_err(|_| "zero kid")?,
        Subject::Authority(parent_subject_key),
        X25519.pubkey_from_secret(&parent_seed),
        [0u8; 32],
    )?;
    let parent_authority = parent_fields.reference;
    let parent_bundle = BundledCertificate::sign(parent_fields, &ada_groups, &ca_seed)
        .map_err(|e| format!("parent authority: {e:?}"))?;
    let parent_leaf_fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: delegated_issuer,
            serial: serial(4)?,
        },
        issuer_kid: KeyId::new(delegated_kid).map_err(|_| "zero delegated kid")?,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&parent_seed),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&parent_beacon),
        subject: Subject::User(uid(UID)?),
    };
    let parent_leaf_bundle = BundledCertificate::sign(parent_leaf_fields, &ada_groups, &delegated_seed)
        .map_err(|e| format!("parent leaf: {e:?}"))?;
    let parent_cred = ParsedCredential::new(parent_leaf_bundle, Some(parent_bundle))
        .map_err(|e| format!("parent credential parse: {e:?}"))?
        .to_bytes()
        .map_err(|e| format!("parent credential encode: {e:?}"))?;

    let imp_fields = cert_fields(
        root_ref(5)?,
        KeyId::new(KID).map_err(|_| "zero kid")?,
        Subject::User(uid(IMP_UID)?),
        X25519.pubkey_from_secret(&imp_seed),
        DalekEd25519.pubkey_from_seed(&imp_beacon),
    )?;
    let imp_cred = ParsedCredential::new(
        BundledCertificate::sign(imp_fields, &imp_groups, &ca_seed)
            .map_err(|e| format!("imp credential: {e:?}"))?,
        None,
    )
    .map_err(|e| format!("imp credential parse: {e:?}"))?
    .to_bytes()
    .map_err(|e| format!("imp credential encode: {e:?}"))?;

    let users = format!(
        "{UID}:{USER}::\n{IMP_UID}:{IMP_USER}::\ng{GID_CPU_ACCESS}:cpu_access::{USER}\ng{GID_COMPUTE}:compute::{USER}\ng{GID_IMPORT}:import::{USER},{IMP_USER}\n"
    )
    .into_bytes();
    let users_sig = directory::sign(&pin, 1, &users, &ca_seed)
        .map_err(|e| format!("users directory sign: {e:?}"))?;

    let mut fixture = Fixture {
        domain_name: domain_name.to_string(),
        domain,
        ca_seed,
        ca_pub,
        pin,
        psk,
        users,
        users_sig,
        node_cred,
        node_digest,
        ada_cred,
        ada_leaf,
        ada_import_cred,
        parent_cred,
        parent_authority,
        imp_cred,
        server_seed,
        ada_seed,
        ada_import_seed,
        parent_seed,
        imp_seed,
        witness_seed,
        witness_pub,
        policy_initial: Vec::new(),
    };
    reconcile_seeds(&mut fixture)?;
    fixture.policy_initial = sign_policy(&fixture, 1, PermMask::ALL_V1, QuotaPolicy::default())?;
    Ok(fixture)
}

fn sign_policy(
    fixture: &Fixture,
    sequence: u64,
    allow: PermMask,
    quota: QuotaPolicy,
) -> Result<Vec<u8>, String> {
    let directory = VerifiedDirectory::verify(&fixture.users_sig, &fixture.users, &fixture.pin, 0)
        .map_err(|e| format!("users directory verify: {e:?}"))?;
    let all_groups = group_set(&[GID_CPU_ACCESS, GID_COMPUTE, GID_IMPORT])?;
    let import_groups = group_set(&[GID_IMPORT])?;
    let ada_uid = uid(UID)?;
    let imp_uid = uid(IMP_UID)?;
    let principals = vec![
        PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: ada_uid,
            mapped_uid: ada_uid,
            projected_groups: all_groups.clone(),
            active_roles: vec![1],
            overrides: Vec::new(),
        },
        PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: imp_uid,
            mapped_uid: imp_uid,
            projected_groups: import_groups,
            active_roles: vec![1],
            overrides: Vec::new(),
        },
    ];
    let tables = PolicyTables {
        domain_hash: fixture.domain.0,
        anon_perm_ceiling: PermMask::EMPTY,
        anon_role: None,
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: fixture.domain.0,
            group_ceiling: all_groups,
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: vec![1],
            max_crl_staleness_sec: 0,
        }],
        claims: Vec::new(),
        scopes: vec![ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&fixture.domain.0, "/"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        }],
        scope_role_rules: vec![ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        }],
        principals,
        projections: Vec::new(),
        quota,
    };
    let params = SigningParams {
        issuer_kid: KID,
        flags: 0,
        policy_seq: sequence,
        issued_epoch: EPOCH,
        min_valid_epoch: FLOOR,
    };
    encode_signed_policy(&DalekEd25519, &fixture.ca_seed, &tables, &directory, &params)
        .map_err(|e| format!("policy encode: {e:?}"))
}

fn quota_tight() -> QuotaPolicy {
    QuotaPolicy {
        profiles: vec![
            QuotaProfile::unlimited(),
            QuotaProfile::default_anon(),
            QuotaProfile {
                sustained_bps: 1024,
                burst_bytes: 512,
                max_iops: 2,
                max_stateful_fids: 64,
                qos_class: 1,
                flags: 2,
            },
        ],
        bindings: vec![QuotaBinding {
            kind: QuotaBindingKind::PrincipalOverride,
            scope_present: false,
            scope_id: 0,
            provider_slot: 0,
            role_id: 0,
            principal_uid: UID,
            quota_id: QuotaProfileId(2),
        }],
    }
}

struct Baseline {
    store: Store,
    witness: Witness,
    receipt: Vec<u8>,
    checkpoint: r9_identity_store::Checkpoint,
}

fn baseline(fixture: &Fixture, dir: &Path, crl: &[u8], now: u64) -> Result<Baseline, String> {
    let cache = dir.join("cache");
    let witness_dir = dir.join("witness");
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let store = Store::create(
        &cache,
        fixture.pin,
        LIMITS,
        Publication { crl, published_unix: now },
        now,
    )
    .map_err(|e| format!("store create: {e:?}"))?;
    store
        .publish_pair(
            Pair {
                signature: &fixture.users_sig,
                users: &fixture.users,
                policy: &fixture.policy_initial,
            },
            now,
        )
        .map_err(|e| format!("store publish_pair: {e:?}"))?;
    let witness = Witness::create(&witness_dir, &store, &fixture.witness_seed)
        .map_err(|e| format!("witness create: {e:?}"))?;
    let receipt = witness.receipt().map_err(|e| format!("witness receipt: {e:?}"))?.to_vec();
    let checkpoint = verify_receipt(&receipt, &fixture.witness_pub)
        .map_err(|e| format!("receipt verify: {e:?}"))?;
    Ok(Baseline { store, witness, receipt, checkpoint })
}

struct Snapshot {
    policy: Vec<u8>,
    crl: Vec<u8>,
    receipt: Vec<u8>,
}

fn initial_crl(fixture: &Fixture) -> Result<Vec<u8>, String> {
    CrlFields { seq: 1, min_valid_epoch: FLOOR, current_epoch: EPOCH }
        .sign(&fixture.pin, &IdSet64::new(), &[], &fixture.ca_seed)
        .map_err(|e| format!("initial crl: {e:?}"))
}

fn build_snapshots(fixture: &Fixture, work: &Path) -> Result<Vec<(&'static str, Snapshot)>, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock unavailable".to_string())?
        .as_secs();
    if now == 0 {
        return Err("clock unavailable".to_string());
    }
    let crl_initial = initial_crl(fixture)?;
    let mut base = baseline(fixture, &work.join("timeline"), &crl_initial, now)?;
    let receipt_initial = base.receipt.clone();
    let mut checkpoint = base.checkpoint;

    let mut out: Vec<(&'static str, Snapshot)> = Vec::new();
    out.push((
        "initial",
        Snapshot {
            policy: fixture.policy_initial.clone(),
            crl: crl_initial.clone(),
            receipt: receipt_initial,
        },
    ));

    let quota_policy = sign_policy(fixture, 2, PermMask::ALL_V1, quota_tight())?;
    base.store
        .publish_pair(
            Pair {
                signature: &fixture.users_sig,
                users: &fixture.users,
                policy: &quota_policy,
            },
            now,
        )
        .map_err(|e| format!("quota publish_pair: {e:?}"))?;
    let receipt = base
        .witness
        .acknowledge(checkpoint, &base.store, &fixture.witness_seed)
        .map_err(|e| format!("quota witness: {e:?}"))?
        .to_vec();
    checkpoint = verify_receipt(&receipt, &fixture.witness_pub)
        .map_err(|e| format!("quota receipt verify: {e:?}"))?;
    out.push((
        "successor-quota",
        Snapshot { policy: quota_policy, crl: crl_initial.clone(), receipt },
    ));

    // Read-only on a leased export keeps LEASE_READ: the server takes a shared
    // lease on every read, so a read needs both (exportfs.rs's demote test
    // uses this same mask).  The guest must still read base.txt after this.
    let demote_policy = sign_policy(
        fixture,
        3,
        PermMask::WALK
            .union(PermMask::READ)
            .union(PermMask::STAT)
            .union(PermMask::LEASE_READ),
        quota_tight(),
    )?;
    base.store
        .publish_pair(
            Pair {
                signature: &fixture.users_sig,
                users: &fixture.users,
                policy: &demote_policy,
            },
            now,
        )
        .map_err(|e| format!("demote publish_pair: {e:?}"))?;
    let receipt = base
        .witness
        .acknowledge(checkpoint, &base.store, &fixture.witness_seed)
        .map_err(|e| format!("demote witness: {e:?}"))?
        .to_vec();
    checkpoint = verify_receipt(&receipt, &fixture.witness_pub)
        .map_err(|e| format!("demote receipt verify: {e:?}"))?;
    out.push((
        "successor-demote",
        Snapshot { policy: demote_policy.clone(), crl: crl_initial.clone(), receipt },
    ));

    let (_floor, crl_leaf) = base
        .store
        .revoke_certificates(checkpoint.crl, &[fixture.ada_leaf], &fixture.ca_seed, now)
        .map_err(|e| format!("leaf revoke: {e:?}"))?;
    let receipt = base
        .witness
        .acknowledge(checkpoint, &base.store, &fixture.witness_seed)
        .map_err(|e| format!("leaf witness: {e:?}"))?
        .to_vec();
    checkpoint = verify_receipt(&receipt, &fixture.witness_pub)
        .map_err(|e| format!("leaf receipt verify: {e:?}"))?;
    out.push((
        "revocation-leaf",
        Snapshot { policy: demote_policy.clone(), crl: crl_leaf, receipt },
    ));

    let (_floor, crl_parent) = base
        .store
        .revoke_certificates(checkpoint.crl, &[fixture.parent_authority], &fixture.ca_seed, now)
        .map_err(|e| format!("parent revoke: {e:?}"))?;
    let receipt = base
        .witness
        .acknowledge(checkpoint, &base.store, &fixture.witness_seed)
        .map_err(|e| format!("parent witness: {e:?}"))?
        .to_vec();
    checkpoint = verify_receipt(&receipt, &fixture.witness_pub)
        .map_err(|e| format!("parent receipt verify: {e:?}"))?;
    out.push((
        "revocation-parent",
        Snapshot { policy: demote_policy.clone(), crl: crl_parent, receipt },
    ));

    let revoked_serials = group_set(&[
        fixture.ada_leaf.serial.get(),
        fixture.parent_authority.serial.get(),
    ])?;
    let uid_set = group_set(&[UID])?;
    let uid_crl = CrlFields {
        seq: 4,
        min_valid_epoch: FLOOR,
        current_epoch: EPOCH,
    }
    .sign(
        &fixture.pin,
        &uid_set,
        &[(
            fixture.pin.key.issuer_id,
            &revoked_serials,
        )],
        &fixture.ca_seed,
    )
    .map_err(|e| format!("uid crl: {e:?}"))?;
    base.store
        .publish_crl(Publication { crl: &uid_crl, published_unix: now }, now)
        .map_err(|e| format!("uid publish_crl: {e:?}"))?;
    let receipt = base
        .witness
        .acknowledge(checkpoint, &base.store, &fixture.witness_seed)
        .map_err(|e| format!("uid witness: {e:?}"))?
        .to_vec();
    verify_receipt(&receipt, &fixture.witness_pub)
        .map_err(|e| format!("uid receipt verify: {e:?}"))?;
    out.push((
        "revocation-uid",
        Snapshot { policy: demote_policy, crl: uid_crl, receipt },
    ));

    let mut previous = verify_receipt(&out[0].1.receipt, &fixture.witness_pub)
        .map_err(|e| format!("initial receipt verify: {e:?}"))?;
    for (name, snapshot) in &out {
        let cp = verify_receipt(&snapshot.receipt, &fixture.witness_pub)
            .map_err(|e| format!("{name} receipt verify: {e:?}"))?;
        if *name != "initial" {
            cp.check_successor(previous)
                .map_err(|e| format!("{name} is not a successor of the previous snapshot: {e:?}"))?;
        }
        let pair = Pair {
            signature: &fixture.users_sig,
            users: &fixture.users,
            policy: &snapshot.policy,
        };
        let list = Publication {
            crl: &snapshot.crl,
            published_unix: cp.crl.published_unix,
        };
        Authorized::verify(
            std::slice::from_ref(&fixture.pin),
            LIMITS,
            cp,
            pair,
            list,
            now,
        )
        .map_err(|e| format!("{name} publication verify: {e:?}"))?;
        previous = cp;
    }

    Ok(out)
}

fn write_snapshot(
    fixture: &Fixture,
    is4: &Path,
    name: &str,
    snapshot: &Snapshot,
) -> Result<(), String> {
    let dir = is4.join("publication").join(name);
    for (role, cred) in [
        ("base", None),
        ("ada", Some(fixture.ada_cred.as_slice())),
        ("ada_import", Some(fixture.ada_import_cred.as_slice())),
        ("parent", Some(fixture.parent_cred.as_slice())),
        ("imp", Some(fixture.imp_cred.as_slice())),
    ] {
        let target = dir.join(role);
        write_file(&target.join("users"), &fixture.users)?;
        write_file(&target.join("users.sig"), &fixture.users_sig)?;
        write_file(&target.join("policy"), &snapshot.policy)?;
        write_file(&target.join("current.crl"), &snapshot.crl)?;
        write_file(&target.join("node.cred"), &fixture.node_cred)?;
        if let Some(cred) = cred {
            write_file(&target.join("user.cred"), cred)?;
        }
    }
    write_file(&is4.join("receipts").join(format!("{name}.ack")), &snapshot.receipt)?;
    Ok(())
}

fn provision(out: &Path, domain_name: &str) -> Result<(), String> {
    if domain_name.is_empty() {
        return Err("empty domain".to_string());
    }
    let is4 = out.join("is4");
    if is4.exists() {
        return Err(format!("{} already exists", is4.display()));
    }
    fs::create_dir_all(&is4).map_err(|e| format!("{}: {e}", is4.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(out, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", out.display()))?;
        fs::set_permissions(&is4, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", is4.display()))?;
    }

    let fixture = create_fixture(domain_name)?;
    let work = out.join(".work");
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let snapshots = build_snapshots(&fixture, &work)?;

    for (name, snapshot) in &snapshots {
        write_snapshot(&fixture, &is4, name, snapshot)?;
    }

    write_file(&is4.join("witness.pub"), &fixture.witness_pub)?;
    write_file(&is4.join("node.digest"), &fixture.node_digest)?;
    write_file(
        &is4.join("meta.rc"),
        format!(
            "domain={}\nuser={}\nuid={}\nimporter={}\nimpuid={}\nimportgid={}\nwitness={}\nnodedigest={}\nexportport=17011\nrexecport=17009\n",
            fixture.domain_name,
            USER,
            UID,
            IMP_USER,
            IMP_UID,
            GID_IMPORT,
            hex(&fixture.witness_pub),
            hex(&fixture.node_digest),
        )
        .as_bytes(),
    )?;

    let profile = |role: &str, service: &str, base: &str| {
        format!(
            "cpu {role} {service} {} {FLOOR} {base} /tmp/current /is4/witness.pub /is4/node.digest\n",
            fixture.domain_name
        )
    };
    write_file(&is4.join("profiles/server.conf"), profile("server", "cpu", "/tmp/pub-server").as_bytes())?;
    write_file(&is4.join("profiles/ada.conf"), profile("client", "cpu", "/tmp/pub-ada").as_bytes())?;
    write_file(
        &is4.join("profiles/ada-import.conf"),
        profile("client", "cpu", "/tmp/pub-ada-import").as_bytes(),
    )?;
    write_file(
        &is4.join("profiles/parent.conf"),
        profile("client", "cpu", "/tmp/pub-parent").as_bytes(),
    )?;
    write_file(&is4.join("profiles/imp.conf"), profile("client", "cpu", "/tmp/pub-imp").as_bytes())?;

    let mut server_blob = [0u8; 64];
    server_blob[..32].copy_from_slice(&fixture.server_seed);
    server_blob[32..].copy_from_slice(&fixture.psk);
    let mut ada_blob = [0u8; 64];
    ada_blob[..32].copy_from_slice(&fixture.ada_seed);
    ada_blob[32..].copy_from_slice(&fixture.psk);
    let mut ada_import_blob = [0u8; 64];
    ada_import_blob[..32].copy_from_slice(&fixture.ada_import_seed);
    ada_import_blob[32..].copy_from_slice(&fixture.psk);
    let mut parent_blob = [0u8; 64];
    parent_blob[..32].copy_from_slice(&fixture.parent_seed);
    parent_blob[32..].copy_from_slice(&fixture.psk);
    let mut imp_blob = [0u8; 64];
    imp_blob[..32].copy_from_slice(&fixture.imp_seed);
    imp_blob[32..].copy_from_slice(&fixture.psk);
    write_private(&is4.join("keys/server.keyblob"), &server_blob)?;
    write_private(&is4.join("keys/ada.keyblob"), &ada_blob)?;
    write_private(&is4.join("keys/ada-import.keyblob"), &ada_import_blob)?;
    write_private(&is4.join("keys/parent.keyblob"), &parent_blob)?;
    write_private(&is4.join("keys/imp.keyblob"), &imp_blob)?;

    fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;

    println!(
        "canonical-export-rexec-fixtures: provisioned domain={} user={} uid={} importer={} impuid={} snapshots={}",
        fixture.domain_name,
        USER,
        UID,
        IMP_USER,
        IMP_UID,
        snapshots.len()
    );
    Ok(())
}

fn emit_mesh_keys(count: usize) -> Result<(), String> {
    for _ in 0..count {
        let xseed = random32()?;
        let eseed = random32()?;
        let xpub = X25519.pubkey_from_secret(&xseed);
        let epub = DalekEd25519.pubkey_from_seed(&eseed);
        println!("{}\t{}\t{}\t{}", hex(&xseed), hex(&eseed), hex(&xpub), hex(&epub));
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [verb, out] if verb == "init" => provision(Path::new(out), DOMAIN_DEFAULT),
        [verb, out, domain] if verb == "init" => provision(Path::new(out), domain),
        [verb, count] if verb == "mesh-keys" => count
            .parse::<usize>()
            .map_err(|_| "mesh-keys: bad count".to_string())
            .and_then(emit_mesh_keys),
        [verb, out] if verb == "driver-key" => driver::key(Path::new(out)),
        [verb, input, policy, out] if verb == "driver" => {
            driver::provision(Path::new(input), Path::new(policy), Path::new(out))
        }
        [verb, input, policy, out] if verb == "successor" => {
            driver::successor(Path::new(input), Path::new(policy), Path::new(out))
        }
        _ => Err(
            "usage: canonical-export-rexec-fixtures init <out-dir> [domain] | mesh-keys <count> | driver-key <out-dir> | driver <input-dir> <policy|-> <out-dir> | successor <input-dir> <policy> <out-dir>"
                .to_string(),
        ),
    };
    if let Err(e) = result {
        eprintln!("canonical-export-rexec-fixtures: {e}");
        std::process::exit(1);
    }
}
