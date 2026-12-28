//! M4.2 live R9MS namespace: nonconflicting QIDs, RBAC-filtered stable
//! snapshots, volatile unpadded binary/text reads, directory filtering,
//! system/anon owner mapping, current shaping, and bounded slots.

use std::sync::{Arc, Mutex};

use crypto::identity::{IssuerId, Uid};
use ds::gcra::ClassFeedbackScales;
use ds::idset64::IdSet64;
use ds::rate_ring::RateAccumulatorRing;
use port::dat::{Chan, DEV_ROOT, OREAD, OTRUNC, OWRITE, QTDIR, QTFILE, Qid};
use port::exportfs::RbacPolicyHandle;
use port::mesh::chan_vfs::{ChanVfs, MeshNamespaceVfs};
use port::mesh::{
    self, MAX_STATS_SLOTS, MESH_FEEDBACK, MESH_STATS, MeshStatsCaller, MeshStatsHooks,
    MeshStatsRegistration,
};
use port::mesh_stats::{
    CoherentFeedbackRecord, EdgeFlags, OWNER_KIND_ANONYMOUS, OwnerKind, R9CF_LEN, R9MS_LEN,
    SYSTEM_OWNER_TIER, decode_r9cs, decode_r9ms, format_r9ms_line, validate_r9ms_v1_semantics,
};
use port::quota_enforcer::{
    PrincipalMeterTable, QuotaVerdict, RequestKind, VerifiedIdentity,
};
use port::ras::{OpenFormat, O_BINARY};
use port::mcslock::{Lock, LockNode};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    ClaimRecord, DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord,
    ProjectionRecord, ProviderRecord, QuotaPolicy, QuotaProfile, QuotaProfileId, ScopeMode,
    ScopeRecord, ScopeRuleEntry, UserScopeOverride,
};

const POLICY_SEQ: u64 = 7;
const ANON_ROLE: u16 = 4;
const FED_UID: u32 = 0x8000_0100;
const FED2_UID: u32 = 0x8000_0200;
const HIGH_DOMAIN_UID: u64 = (1u64 << 32) + 1001;
const HIGH_FED_UID: u64 = (1u64 << 63) + 17;

static TEST_LOCK: Mutex<()> = Mutex::new(());
static STATIC_CALLER: Mutex<Option<MeshStatsCaller>> = Mutex::new(None);

fn hook_caller() -> Option<MeshStatsCaller> {
    STATIC_CALLER.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn set_caller(caller: MeshStatsCaller) {
    *STATIC_CALLER.lock().unwrap_or_else(|p| p.into_inner()) = Some(caller);
}

fn open_slot(name: &[u8]) -> port::dat::Chan {
    let root = mesh::attach(b"").expect("#m attaches");
    let file = mesh::walk(&root, name).expect("stats name walks");
    mesh::open(&file, OREAD | O_BINARY).expect("stats file opens")
}

fn walk_state(
    root: &port::dat::Chan,
    name: &[u8],
) -> Result<port::dat::Chan, &'static str> {
    mesh::walk(root, name)
}

struct Env {
    convs: Vec<u32>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    fn new() -> Env {
        let lock = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        mesh::set_stats_hooks(Some(MeshStatsHooks { caller: hook_caller }));
        Env { convs: Vec::new(), _lock: lock }
    }

    fn install_policy(&self, seq: u64) -> RbacPolicyHandle {
        let policy = stats_policy(seq);
        mesh::set_stats_policy(Some(Arc::clone(&policy)));
        policy
    }

    fn register(&mut self, reg: MeshStatsRegistration) {
        let conv = reg.conv_id;
        mesh::register_stats_connection(reg).expect("stats row registers");
        self.convs.push(conv);
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for conv in self.convs.drain(..) {
            let _ = mesh::unregister_stats_connection(conv);
        }
        *STATIC_CALLER.lock().unwrap_or_else(|p| p.into_inner()) = None;
        mesh::set_stats_hooks(None);
        mesh::set_stats_policy(None);
    }
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn stats_policy(seq: u64) -> RbacPolicyHandle {
    let allow = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    let mut rules: Vec<ScopeRuleEntry> = Vec::new();
    rules.extend([
        ScopeRuleEntry {
            scope_id: 2,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 2,
            role_id: 2,
            allow: allow.union(PermMask::DELEGATE),
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 2,
            role_id: 3,
            allow: allow.union(PermMask::DELEGATE),
            guard_deny: PermMask::READ.union(PermMask::DELEGATE),
        },
        ScopeRuleEntry {
            scope_id: 2,
            role_id: ANON_ROLE,
            allow,
            guard_deny: PermMask::EMPTY,
        },
    ]);
    rules.sort_by_key(|r| (r.scope_id, r.role_id));
    let domain_hash = [0u8; 16];
    let scopes = vec![
        ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/"),
            scope_mode: ScopeMode::PosixGroupSet,
            stateless_epoch: 1,
            flags: 0,
        },
        ScopeRecord {
            scope_id: 2,
            parent_scope_id: 0,
            canon_path: "/net/mesh".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/net/mesh"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        },
    ];
    let principals = vec![
        principal(0, 1001, 1001, 1, Vec::new()),
        principal(0, 1002, 1002, 1, Vec::new()),
        principal(0, 1003, 1003, 2, Vec::new()),
        principal(
            0,
            1004,
            1004,
            1,
            vec![UserScopeOverride {
                scope_id: 2,
                allow: PermMask::EMPTY,
                deny: PermMask::READ,
            }],
        ),
        principal(0, 1005, 1005, 3, Vec::new()),
        principal(0, HIGH_DOMAIN_UID, HIGH_DOMAIN_UID, 1, Vec::new()),
        principal(1, u64::from(FED_UID), u64::from(FED_UID), 1, Vec::new()),
        principal(1, HIGH_FED_UID, HIGH_FED_UID, 1, Vec::new()),
        principal(2, u64::from(FED2_UID), u64::from(FED2_UID), 2, Vec::new()),
    ];
    let providers = vec![
        provider(0, PermMask::ALL_V1),
        provider(1, PermMask::ALL_V1),
        provider(2, PermMask::WALK),
    ];
    let quota = QuotaPolicy::default();
    let base = DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 0,
            anon_perm_ceiling: allow,
            anon_flags: 1,
            anon_role_id: Some(ANON_ROLE),
            domain_hash,
            provider_count: providers.len() as u32,
            claim_count: 0,
            scope_count: scopes.len() as u32,
            rule_count: rules.len() as u32,
            principal_count: principals.len() as u32,
            projection_count: 0,
            quota_profile_count: quota.profiles.len() as u32,
            quota_binding_count: quota.bindings.len() as u32,
            arena_byte_len: 0,
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            body_blake3: [0u8; 32],
            ed25519_sig: [0u8; 64],
        },
        providers,
        claims: Vec::<ClaimRecord>::new(),
        scopes,
        scope_role_rules: rules,
        principals,
        projections: Vec::<ProjectionRecord>::new(),
        quota,
        directory: DirectoryLabels {
            sequence: 1,
            digest: [0u8; 32],
            user_labels: Vec::new(),
            group_labels: Vec::new(),
            block_len: 56,
        },
    };
    Arc::new(Lock::new("mesh-stats-policy", base))
}

fn provider(slot: u16, ceiling: PermMask) -> ProviderRecord {
    ProviderRecord {
        provider_slot: slot,
        enabled: true,
        crl_fail_closed: true,
        provider_domain_hash: [0u8; 16],
        group_ceiling: IdSet64::new(),
        allowed_perm_ceiling: ceiling,
        default_roles: Vec::new(),
        max_crl_staleness_sec: 0,
    }
}

fn principal(
    provider_slot: u16,
    uid_value: u64,
    mapped: u64,
    role: u16,
    overrides: Vec<UserScopeOverride>,
) -> PrincipalRecord {
    PrincipalRecord {
        provider_slot,
        flags: 1,
        uid: uid(uid_value),
        mapped_uid: uid(mapped),
        projected_groups: IdSet64::new(),
        active_roles: vec![role],
        overrides,
    }
}

fn domain_caller(uid_value: u32) -> MeshStatsCaller {
    let value = uid(u64::from(uid_value));
    MeshStatsCaller::verified(VerifiedIdentity::domain_member(0, value, value, POLICY_SEQ))
}

fn federated_caller(provider_slot: u16, uid_value: u32) -> MeshStatsCaller {
    let value = uid(u64::from(uid_value));
    MeshStatsCaller::verified(VerifiedIdentity::federated(
        provider_slot,
        value,
        value,
        POLICY_SEQ,
    ))
}

fn system_caller() -> MeshStatsCaller {
    MeshStatsCaller::verified(VerifiedIdentity::system_pool(POLICY_SEQ))
}

fn nominal_registration(
    conv: u32,
    peer_byte: u8,
    owner: OwnerKind,
    provider_slot: u16,
    owner_uid: Option<Uid>,
) -> MeshStatsRegistration {
    let mut reg = MeshStatsRegistration::new(
        conv,
        [peer_byte; 16],
        owner,
        provider_slot,
        owner_uid,
    );
    reg.active_lanes = 0x07;
    reg.hop_count_est = 1;
    reg
}

fn install_standard_rows(env: &mut Env) {
    env.register(nominal_registration(
        10,
        0x10,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    ));
    env.register(nominal_registration(
        11,
        0x11,
        OwnerKind::DomainMember { uid: 1002 },
        0,
        Some(uid(1002)),
    ));
    env.register(nominal_registration(
        12,
        0x12,
        OwnerKind::Federated { uid: FED_UID },
        1,
        Some(uid(u64::from(FED_UID))),
    ));
    env.register(nominal_registration(13, 0x13, OwnerKind::Anonymous, 0, None));
    env.register(nominal_registration(14, 0x14, OwnerKind::SystemPool, 0, None));
}

fn read_all(chan: &mut port::dat::Chan, count: u32) -> Result<Vec<u8>, &'static str> {
    let mut buf = vec![0u8; count as usize];
    let n = mesh::read(chan, &mut buf, 0)?;
    buf.truncate(n as usize);
    Ok(buf)
}

fn stat_names(buf: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 43 <= buf.len() {
        let rec_size = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
        let total = 2 + rec_size;
        if pos + total > buf.len() {
            break;
        }
        let name_len = u16::from_le_bytes([buf[pos + 41], buf[pos + 42]]) as usize;
        if pos + 43 + name_len <= pos + total {
            out.push(buf[pos + 43..pos + 43 + name_len].to_vec());
        }
        pos += total;
    }
    out
}

#[test]
fn namespace_qids_binary_text_pagination_freshness_and_shaping() {
    let mut env = Env::new();
    env.install_policy(POLICY_SEQ);
    let ring = Arc::new(RateAccumulatorRing::new());
    ring.record_rx(0, 1200);
    ring.record_tx(0, 400, false);
    for _ in 0..12 {
        ring.record_rtt_us(0, 2_000);
    }
    let table = Arc::new(PrincipalMeterTable::new());
    let identity = VerifiedIdentity::domain_member(0, uid(1001), uid(1001), POLICY_SEQ);
    let profile = QuotaProfile {
        sustained_bps: 1_000_000,
        burst_bytes: 0,
        max_iops: 100,
        max_stateful_fids: 10,
        qos_class: 1,
        flags: 0,
    };
    let scales = ClassFeedbackScales::nominal();
    match table.charge_request(
        &identity,
        &profile,
        Some(QuotaProfileId(2)),
        &scales,
        RequestKind::Data { bytes: 1, is_bulk_stream_open: false },
        0,
        0,
        false,
        None,
    ) {
        QuotaVerdict::Reject { .. } => {}
        other => panic!("throttle probe should reject, got {other:?}"),
    }
    let mut reg = nominal_registration(
        10,
        0x10,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    );
    reg.ring = Some(Arc::clone(&ring));
    reg.meter_table = Some(Arc::clone(&table));
    reg.identity = Some(identity);
    env.register(reg);
    set_caller(domain_caller(1001));

    let root = mesh::attach(b"").expect("#m root");
    let stats = walk_state(&root, b"stats").expect("aggregate stats walks");
    assert_eq!((stats.qid.path, stats.qid.typ), (MESH_STATS, QTFILE));
    assert_eq!(MESH_STATS, 5, "new aggregate stats QID follows existing entries");
    assert_eq!(MESH_FEEDBACK, 6, "new feedback QID follows stats");
    let feedback = walk_state(&root, b"feedback").expect("feedback walks");
    assert_eq!(feedback.qid.path, MESH_FEEDBACK);
    let status = walk_state(&root, b"status").expect("legacy status walks");
    assert_eq!(status.qid.path, 2);
    let ring_file = walk_state(&root, b"ring").expect("legacy ring walks");
    assert_eq!(ring_file.qid.path, 4);
    let conn = walk_state(&root, b"10").expect("conn dir walks");
    assert_eq!(conn.qid.typ, QTDIR);
    assert_eq!(conn.qid.path & !0xffff_ffff, 1u64 << 40);

    let mut chan = open_slot(b"stats");
    let first = read_all(&mut chan, 512).expect("binary stats read");
    assert_eq!(first.len(), R9MS_LEN, "exactly one 104-byte record");
    let row = decode_r9ms(&first).expect("R9MS decodes");
    validate_r9ms_v1_semantics(&row).expect("v1 semantic validation");
    assert_eq!(row.conv_id, 10);
    assert_eq!(row.owner, OwnerKind::DomainMemberUid { uid: uid(1001) });
    assert_eq!(row.policy_seq, POLICY_SEQ);
    assert_eq!(row.rx_bps, 75_000);
    assert_eq!(row.tx_bps, 25_000);
    assert_eq!(row.window_ms, 16);
    assert!(row.state_flags.contains(EdgeFlags::RBAC_SHAPING));
    assert_eq!(row.feedback_scale_q8, 255, "throttle shaping is not inferred from Q8 alone");
    assert_eq!(row.hop_count_est, 1);

    // Fresh volatile read: offset 0 refreshes live metrics and swaps snapshot.
    ring.record_rx(0, 800);
    let mut second = open_slot(b"stats");
    let data = read_all(&mut second, R9MS_LEN as u32).expect("fresh read");
    let row2 = decode_r9ms(&data).expect("fresh R9MS");
    assert_eq!(row2.total_rx_bytes, 2000);
    assert_ne!(row2.total_rx_bytes, row.total_rx_bytes);

    // Alignment and short buffers are explicit errors.
    let mut small = vec![0u8; 95];
    assert_eq!(mesh::read(&mut chan, &mut small, 0), Err("mesh: short buffer"));
    let mut unaligned = vec![0u8; R9MS_LEN];
    assert_eq!(mesh::read(&mut chan, &mut unaligned, 24), Err("mesh: invalid offset"));
    let mut past_eof = vec![0u8; R9MS_LEN];
    assert_eq!(mesh::read(&mut chan, &mut past_eof, R9MS_LEN as u64).expect("EOF read"), 0);

    // ASCII text exposes the same fields/values.
    let ascii = mesh::walk(&root, b"stats").expect("stats walks");
    let mut text_chan = mesh::open(&ascii, OREAD).expect("ASCII open");
    let mut text = vec![0u8; 1024];
    let n = mesh::read(&mut text_chan, &mut text, 0).expect("text read") as usize;
    let line = std::str::from_utf8(&text[..n]).expect("utf-8").trim_end_matches('\n');
    assert_eq!(line, format_r9ms_line(&row2));
    assert!(line.contains("scale_q8=255"));
    assert!(line.contains("shaping=1"));

    // Per-connection R9CS stats and binary-only feedback.
    let conn = walk_state(&root, b"10").expect("conn dir");
    let conn_stats = mesh::walk(&conn, b"stats").expect("conn stats walks");
    assert_eq!(conn_stats.qid.path, MESH_STATS);
    let mut conn_chan = mesh::open(&conn_stats, OREAD | O_BINARY).expect("conn stats open");
    let conn_bytes = read_all(&mut conn_chan, 64).expect("conn R9CS read");
    assert_eq!(conn_bytes.len(), 64);
    let conn_row = decode_r9cs(&conn_bytes).expect("R9CS decodes");
    assert!(conn_row.flags.contains(port::mesh_stats::ConnFlags::RBAC_SHAPING));
    assert!(conn_row.flags.contains(port::mesh_stats::ConnFlags::BULK_ACTIVE));

    let fb = mesh::walk(&root, b"feedback").expect("feedback walks");
    assert_eq!(mesh::open(&fb, OREAD).err(), Some("mesh: feedback requires binary open"));
    let fb_chan = open_slot(b"feedback");
    let mut fb_buf = vec![0u8; R9CF_LEN];
    let n = mesh::read(&mut { fb_chan }, &mut fb_buf, 0).expect("R9CF read") as usize;
    assert_eq!(n, R9CF_LEN);
    let record = CoherentFeedbackRecord::decode(&fb_buf).expect("R9CF decodes");
    assert_eq!(record.conv_id, 10);
    assert_eq!(record.owner, OwnerKind::DomainMemberUid { uid: uid(1001) });
    assert_eq!(record.policy_seq, POLICY_SEQ);
    assert!(record.published_generation >= 1);
    assert_eq!(record.base_fp10[0], 1024);
    // The published coherent record's shaping flag reflects the throttle.
    assert_eq!(record.flags & 0x02, 0x02);
}

#[test]
fn rbac_filters_owner_auditor_deny_provider_anonymous_and_system_rows() {
    let mut env = Env::new();
    env.install_policy(POLICY_SEQ);
    install_standard_rows(&mut env);
    let root = mesh::attach(b"").expect("#m root");

    // Owner sees only its own row.
    set_caller(domain_caller(1001));
    let mut stat_buf = vec![0u8; 512];
    let stats_qid = walk_state(&root, b"stats").expect("stats walks");
    assert!(mesh::stat(&stats_qid, &mut stat_buf).expect("owner stat") > 0);
    let mut owner = open_slot(b"stats");
    let bytes = read_all(&mut owner, 1024).expect("owner read");
    assert_eq!(bytes.len(), R9MS_LEN);
    assert_eq!(decode_r9ms(&bytes).unwrap().conv_id, 10);
    // Another domain owner sees only its row.
    set_caller(domain_caller(1002));
    let mut other = open_slot(b"stats");
    let bytes = read_all(&mut other, 1024).expect("other owner read");
    assert_eq!(bytes.len(), R9MS_LEN);
    assert_eq!(decode_r9ms(&bytes).unwrap().conv_id, 11);

    // Auditor sees every row, in stable ascending (peer_node_id, conv_id) order.
    set_caller(domain_caller(1003));
    let mut audit = open_slot(b"stats");
    let bytes = read_all(&mut audit, 1024).expect("auditor read");
    assert_eq!(bytes.len(), 5 * R9MS_LEN);
    let rows: Vec<_> = bytes
        .chunks_exact(R9MS_LEN)
        .map(|chunk| decode_r9ms(chunk).expect("audit row"))
        .collect();
    assert_eq!(rows.iter().map(|r| r.conv_id).collect::<Vec<_>>(), vec![10, 11, 12, 13, 14]);
    // Exact two-record page and stable aligned pagination.
    let two = 2 * R9MS_LEN;
    let mut audit_page = open_slot(b"stats");
    let mut page = vec![0u8; two];
    assert_eq!(mesh::read(&mut audit_page, &mut page, 0).expect("page 1"), two as u64);
    let mut page2 = vec![0u8; two];
    assert_eq!(mesh::read(&mut audit_page, &mut page2, two as u64).expect("page 2"), two as u64);
    let convs: Vec<u32> = page2
        .chunks_exact(R9MS_LEN)
        .map(|c| decode_r9ms(c).unwrap().conv_id)
        .collect();
    assert_eq!(convs, vec![12, 13]);

    // Explicit user deny strips READ even though the caller owns a row.
    set_caller(domain_caller(1004));
    let denied = walk_state(&root, b"stats").expect("walk uses WALK, not READ");
    assert_eq!(
        mesh::open(&denied, OREAD | O_BINARY).err(),
        Some("permission denied")
    );
    // Guard deny strips READ/DELEGATE from an otherwise permissive role.
    set_caller(domain_caller(1005));
    let guarded = walk_state(&root, b"stats").expect("walk still permitted");
    assert_eq!(
        mesh::open(&guarded, OREAD | O_BINARY).err(),
        Some("permission denied")
    );

    // Federated principal sees its own provider-scoped row.
    set_caller(federated_caller(1, FED_UID));
    let mut fed = open_slot(b"stats");
    let bytes = read_all(&mut fed, 1024).expect("federated read");
    assert_eq!(bytes.len(), R9MS_LEN);
    let row = decode_r9ms(&bytes).unwrap();
    assert_eq!(row.conv_id, 12);
    assert_eq!(row.owner, OwnerKind::FederatedUid { uid: uid(u64::from(FED_UID)) });

    // Provider ceiling clamps the auditor role to WALK only: no aggregate or
    // per-connection topology leaks through walk/list/open.
    set_caller(federated_caller(2, FED2_UID));
    let provider_walk = walk_state(&root, b"stats").expect("WALK survives provider ceiling");
    assert_eq!(
        mesh::open(&provider_walk, OREAD | O_BINARY).err(),
        Some("permission denied")
    );
    let mut stat_buf = vec![0u8; 512];
    assert_eq!(mesh::stat(&provider_walk, &mut stat_buf).err(), Some("permission denied"));
    let root_dir = mesh::attach(b"").unwrap();
    let mut opened_root = mesh::open(&root_dir, OREAD).expect("root dir opens");
    let mut listing = vec![0u8; 4096];
    let n = mesh::read(&mut opened_root, &mut listing, 0).expect("root listing");
    let names = stat_names(&listing[..n as usize]);
    assert!(!names.iter().any(|name| name == b"10"), "provider-ceiling listing hides conns");
    assert!(!names.iter().any(|name| name == b"13"), "provider-ceiling listing hides conns");
    assert_eq!(walk_state(&root, b"10").err(), Some("mesh: name not found"));

    // Anonymous sees only the anonymous row and its own directory entry.
    set_caller(MeshStatsCaller::anonymous());
    let mut anon = open_slot(b"stats");
    let bytes = read_all(&mut anon, 1024).expect("anonymous read");
    assert_eq!(bytes.len(), R9MS_LEN);
    let row = decode_r9ms(&bytes).unwrap();
    assert_eq!(row.conv_id, 13);
    assert_eq!(row.owner, OwnerKind::Anonymous);
    assert_eq!(row.owner.to_wire(), (OWNER_KIND_ANONYMOUS, 0));
    let mut opened_root = mesh::open(&root, OREAD).expect("root dir opens");
    let n = mesh::read(&mut opened_root, &mut listing, 0).expect("anon root listing");
    let names = stat_names(&listing[..n as usize]);
    assert!(names.iter().any(|name| name == b"stats"));
    assert!(names.iter().any(|name| name == b"13"));
    assert!(!names.iter().any(|name| name == b"10"));
    assert!(!names.iter().any(|name| name == b"14"));
    assert_eq!(walk_state(&root, b"10").err(), Some("mesh: name not found"));
    assert!(walk_state(&root, b"13").is_ok());
    assert_eq!(walk_state(&root, b"14").err(), Some("mesh: name not found"));

    // System-pool owner maps to tier 0xFF / uid 0 and never sees other rows
    // without READ permission.
    set_caller(system_caller());
    let mut sys = open_slot(b"stats");
    let bytes = read_all(&mut sys, 1024).expect("system read");
    assert_eq!(bytes.len(), R9MS_LEN);
    let row = decode_r9ms(&bytes).unwrap();
    assert_eq!(row.conv_id, 14);
    assert_eq!(row.owner, OwnerKind::SystemPool);
    assert_eq!(row.owner.to_wire(), (SYSTEM_OWNER_TIER, 0));
}

#[test]
fn full_width_owner_uids_survive_live_namespace_without_truncation() {
    let mut env = Env::new();
    env.install_policy(POLICY_SEQ);
    env.register(nominal_registration(
        21,
        0x21,
        OwnerKind::DomainMemberUid { uid: uid(HIGH_DOMAIN_UID) },
        0,
        Some(uid(HIGH_DOMAIN_UID)),
    ));
    env.register(nominal_registration(
        22,
        0x22,
        OwnerKind::FederatedUid { uid: uid(HIGH_FED_UID) },
        1,
        Some(uid(HIGH_FED_UID)),
    ));

    set_caller(MeshStatsCaller::verified(VerifiedIdentity::domain_member(
        0,
        uid(HIGH_DOMAIN_UID),
        uid(HIGH_DOMAIN_UID),
        POLICY_SEQ,
    )));
    let mut chan = open_slot(b"stats");
    let bytes = read_all(&mut chan, 1024).expect("high domain owner read");
    assert_eq!(bytes.len(), R9MS_LEN);
    let row = decode_r9ms(&bytes).unwrap();
    assert_eq!(row.conv_id, 21);
    assert_eq!(row.owner, OwnerKind::DomainMemberUid { uid: uid(HIGH_DOMAIN_UID) });
    assert_eq!(row.owner.to_wire(), (2, HIGH_DOMAIN_UID));

    set_caller(MeshStatsCaller::verified(VerifiedIdentity::federated(
        1,
        uid(HIGH_FED_UID),
        uid(HIGH_FED_UID),
        POLICY_SEQ,
    )));
    let mut chan = open_slot(b"stats");
    let bytes = read_all(&mut chan, 1024).expect("high federated owner read");
    assert_eq!(bytes.len(), R9MS_LEN);
    let row = decode_r9ms(&bytes).unwrap();
    assert_eq!(row.conv_id, 22);
    assert_eq!(row.owner, OwnerKind::FederatedUid { uid: uid(HIGH_FED_UID) });
    assert_eq!(row.owner.to_wire(), (1, HIGH_FED_UID));

    let fb = mesh::walk(&mesh::attach(b"").unwrap(), b"feedback").unwrap();
    let mut fb_chan = mesh::open(&fb, OREAD | O_BINARY).expect("feedback opens binary");
    let mut fb_buf = vec![0u8; R9CF_LEN];
    let n = mesh::read(&mut fb_chan, &mut fb_buf, 0).expect("feedback read") as usize;
    assert_eq!(n, R9CF_LEN);
    let record = CoherentFeedbackRecord::decode(&fb_buf).expect("R9CF decodes");
    assert_eq!(record.owner, OwnerKind::FederatedUid { uid: uid(HIGH_FED_UID) });
}

#[test]
fn snapshot_staleness_row_generation_and_slot_exhaustion() {
    let mut env = Env::new();
    let policy = env.install_policy(POLICY_SEQ);
    install_standard_rows(&mut env);
    set_caller(domain_caller(1003));

    let mut chan = open_slot(b"stats");
    let mut page = vec![0u8; R9MS_LEN];
    assert_eq!(mesh::read(&mut chan, &mut page, 0).expect("snapshot start"), R9MS_LEN as u64);
    assert_eq!(decode_r9ms(&page).unwrap().conv_id, 10);
    // Row-set change invalidates offset > 0 pagination.
    assert!(mesh::unregister_stats_connection(14));
    assert_eq!(
        mesh::read(&mut chan, &mut page, R9MS_LEN as u64).err(),
        Some("mesh: stale snapshot")
    );
    // Offset 0 starts a fresh snapshot and sees the new authorized set.
    let mut fresh = vec![0u8; 1024];
    let n = mesh::read(&mut chan, &mut fresh, 0).expect("fresh snapshot") as usize;
    assert_eq!(n, 4 * R9MS_LEN);
    assert!(!fresh[..n]
        .chunks_exact(R9MS_LEN)
        .any(|c| decode_r9ms(c).unwrap().conv_id == 14));

    // Policy generation change invalidates the open snapshot, even across
    // 32 bits (full-u64 generation).
    {
        let node = LockNode::new();
        let mut guard = policy.lock(&node);
        let mut base = guard.clone();
        base.header.policy_seq = POLICY_SEQ + 1;
        *guard = base;
    }
    assert_eq!(
        mesh::read(&mut chan, &mut page, R9MS_LEN as u64).err(),
        Some("mesh: stale snapshot")
    );

    // Fixed-capacity row table refuses a 65th row and reclaims cleanly.
    for conv in [10, 11, 12, 13] {
        assert!(mesh::unregister_stats_connection(conv));
    }
    env.install_policy(POLICY_SEQ);
    set_caller(domain_caller(1003));
    for conv in 0..MAX_STATS_SLOTS as u32 {
        env.register(nominal_registration(
            conv,
            0x40,
            OwnerKind::DomainMember { uid: 1001 },
            0,
            Some(uid(1001)),
        ));
    }
    let overflow = nominal_registration(
        MAX_STATS_SLOTS as u32,
        0x40,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    );
    assert_eq!(
        mesh::register_stats_connection(overflow),
        Err("mesh: stats table full")
    );
    let duplicate = nominal_registration(
        1,
        0x40,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    );
    assert_eq!(
        mesh::register_stats_connection(duplicate),
        Err("mesh: stats conv already registered")
    );
    assert!(mesh::unregister_stats_connection(0));
    env.register(nominal_registration(
        MAX_STATS_SLOTS as u32,
        0x40,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    ));
}

#[test]
fn chan_vfs_mesh_namespace_projection_uses_exporter_caller_and_is_read_only() {
    let mut env = Env::new();
    let policy = env.install_policy(POLICY_SEQ);
    env.register(nominal_registration(
        10,
        0x10,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    ));
    let caller = domain_caller(1001);

    let empty_root = || Chan::new(DEV_ROOT, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
    let mut plain = ChanVfs::standalone(empty_root(), true).expect("plain chan vfs");
    let plain_root = plain.attach_fid(1, b"").expect("plain root");
    assert!(
        plain.walk_fid(1, &plain_root, 2, b"net").is_err(),
        "telemetry=none ChanVfs must not insert synthetic /net"
    );

    let inner = ChanVfs::standalone(empty_root(), true).expect("chan vfs");
    let mut vfs = MeshNamespaceVfs::new(inner, caller.clone(), Some(policy));
    assert_eq!(vfs.caller(), &caller);
    let root = vfs.attach_fid(1, b"").expect("root");
    let net = vfs.walk_fid(1, &root, 2, b"net").expect("synthetic net");
    assert!(vfs.is_synthetic_fid(2));
    let mesh = vfs.walk_fid(2, &net, 3, b"mesh").expect("synthetic mesh");
    assert!(vfs.is_synthetic_fid(3));
    assert!(vfs.walk_fid(3, &mesh, 4, b"ctl").is_err(), "no synthetic #m/ctl");
    let stats = vfs.walk_fid(3, &mesh, 5, b"stats").expect("synthetic stats");
    assert!(vfs.is_synthetic_fid(5));
    assert!(!vfs.inner().contains_fid(5));
    vfs.open_fid(5, &stats, OREAD as u8, OpenFormat::BINARY_V1)
        .expect("open synthetic stats");
    let bytes = vfs
        .read_fid(5, &stats, 0, 512, OpenFormat::BINARY_V1)
        .expect("read synthetic stats");
    assert_eq!(bytes.len(), R9MS_LEN);
    let row = decode_r9ms(&bytes).expect("R9MS row");
    assert_eq!(row.conv_id, 10);
    assert_eq!(row.owner, OwnerKind::DomainMemberUid { uid: uid(1001) });
    assert_eq!(
        vfs.write_fid(5, &stats, 0, b"x"),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    assert_eq!(
        vfs.wstat_fid(5, &stats, &[0u8; 41]),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    assert_eq!(vfs.sync_fid(5, &stats), Err("mesh: sync unsupported"));
    let stats2 = vfs.walk_fid(3, &mesh, 6, b"stats").expect("second stats");
    assert_eq!(
        vfs.open_fid(6, &stats2, (OWRITE | OTRUNC) as u8, OpenFormat::BINARY_V1),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    assert_eq!(
        vfs.create_fid(3, &mesh, b"x", 0o644, 0, OpenFormat::Ascii).err(),
        Some("mesh: synthetic mesh namespace is read-only")
    );
    let stats3 = vfs.walk_fid(3, &mesh, 7, b"stats").expect("third stats");
    assert_eq!(
        vfs.remove_fid(7, &stats3),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    assert!(!vfs.contains_fid(7));

    let collision_root = Chan::new(
        DEV_ROOT,
        Qid { path: (1u64 << 63) | 1, vers: 0, typ: QTDIR },
        0,
    );
    let inner_collision = ChanVfs::standalone(collision_root, true).expect("collision vfs");
    let mut collision = MeshNamespaceVfs::new(
        inner_collision,
        caller,
        Some(stats_policy(POLICY_SEQ)),
    );
    assert_eq!(
        collision.attach_fid(1, b"").err(),
        Some("mesh: reserved synthetic qid collision")
    );
    assert!(!collision.contains_fid(1));
    assert!(!collision.inner().contains_fid(1));
}

#[test]
fn r9ms_policy_overflow_is_explicit_while_feedback_carries_full_u64() {
    let mut env = Env::new();
    let seq = 1u64 << 32;
    env.install_policy(seq);
    let mut reg = nominal_registration(
        7,
        0x77,
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    );
    let ring = Arc::new(RateAccumulatorRing::new());
    ring.record_auth_drop(0);
    reg.ring = Some(ring);
    env.register(reg);
    set_caller(domain_caller(1001));

    let mut chan = open_slot(b"stats");
    let mut buf = vec![0u8; R9MS_LEN];
    assert_eq!(
        mesh::read(&mut chan, &mut buf, 0),
        Err("mesh: policy sequence overflow")
    );

    let fb = mesh::walk(&mesh::attach(b"").unwrap(), b"feedback").unwrap();
    let mut fb_chan = mesh::open(&fb, OREAD | O_BINARY).expect("feedback opens binary");
    let mut fb_buf = vec![0u8; R9CF_LEN];
    let n = mesh::read(&mut fb_chan, &mut fb_buf, 0).expect("feedback read") as usize;
    assert_eq!(n, R9CF_LEN);
    let record = CoherentFeedbackRecord::decode(&fb_buf).expect("R9CF decodes");
    assert_eq!(record.policy_seq, seq, "full u64 policy generation survives R9CF");
    assert_eq!(record.conv_id, 7);
    assert_eq!(record.window_drop_count, 1);
    assert_eq!(record.total_auth_drops, 1);
    assert_eq!(record.base_fp10, [1024, 665, 256, 51]);
    assert_eq!(record.elastic_fp10, [1024, 665, 256, 51]);
    assert_eq!(record.feedback_tick, 0);
}
