//! Plan 06-21 whole-compound quota admission and session operation-ID pins.

use std::sync::Arc;

use crypto::identity::{IssuerId, Uid};
use crypto::key::Key;
use crypto::lane::MeshLane;
use ds::idset64::IdSet64;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::dat::{ORDWR, OREAD};
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{
    COMPOUND_EQUOTA, COMPOUND_OK, DialectDecision, ExportSession, ExportVfs,
    MutationSupport, RbacPolicyHandle, ServerBootstrapDriver, SimpleVfs,
};
use port::features::{FeatureMask, ServerFeaturePolicy, FEAT_OPERATION_ID};
use port::mcslock::Lock;
use port::operation::{OperationKey, ERR_CONFLICT, ERR_INVALID, ERR_REQUIRED, ERR_UNSUPPORTED};
use port::operation_journal::OperationJournalIo;
use port::quota_enforcer::PrincipalMeterTable;
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord, ProjectionRecord,
    ProviderRecord, QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile, QuotaProfileId,
    ScopeMode, ScopeRecord, ScopeRuleEntry,
};

const SECRET: [u8; 32] = [0x55; 32];
const OP_ID: [u8; 16] = [
    0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78, 0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1, 0xf0,
];

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn feature_session(features: FeatureMask) -> (ExportSession, Session) {
    let mut server = ServerBootstrapDriver::with_feature_policy(
        0,
        TransportConfig::default(),
        ServerFeaturePolicy { supported: features },
    );
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize: 8192,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: Some(features),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, &mut factotum).expect("Tversion");
    assert!(matches!(decision, Some(DialectDecision::NativeAead { .. })));
    client.absorb(&rversion);
    let tauth = frame(
        wire::TAUTH,
        1,
        &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
    );
    client.absorb(&tauth);
    let (rauth, _, _) = server.on_plain_frame(&tauth, &mut factotum).expect("Rauth");
    client.absorb(&rauth);
    let twrite = frame(
        wire::TWRITE,
        2,
        &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange".to_vec() }),
    );
    client.absorb(&twrite);
    let (rwrite, _, _) = server.on_plain_frame(&twrite, &mut factotum).expect("Rwrite");
    client.absorb(&rwrite);
    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, &mut factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("final Tread finishes session");
    let secret = factotum.session_secret().expect("secret");
    let client_session = client.finish(secret);
    (session, client_session)
}

fn one_rpc_ext(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    typ: u8,
    tag: u16,
    exts: &Exts<'_>,
    message: &Msg,
) -> Msg {
    let mut packet = client
        .seal(typ, tag, [0u8; 8], exts, &body(message), 0)
        .expect("client seals");
    let mut factotum = MockFactotum;
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .unwrap_or_else(|e| panic!("server handles typ={typ} tag={tag}: {e:?}"));
    let mut reply = replies.into_iter().next().expect("server replies");
    let verified = client
        .open(Unverified::new(&mut reply, 8192).expect("reply frames"), 0)
        .expect("client opens reply");
    msg::decode_body(verified.header().typ, verified.body()).expect("reply decodes")
}

fn attach(client: &mut Session, server: &mut ExportSession, vfs: &mut SimpleVfs, fid: u32) {
    let reply = one_rpc_ext(
        client,
        server,
        vfs,
        wire::TATTACH,
        1,
        &Exts::default(),
        &Msg::Tattach { fid, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert!(matches!(reply, Msg::Rattach { .. }), "attach: {reply:?}");
}

fn walk(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    fid: u32,
    newfid: u32,
    name: &[u8],
) -> Msg {
    one_rpc_ext(
        client,
        server,
        vfs,
        wire::TWALK,
        2,
        &Exts::default(),
        &Msg::Twalk { fid, newfid, wname: vec![name.to_vec()] },
    )
}

fn compound_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut SimpleVfs,
    tag: u16,
    ops: &[Msg],
    op_id: Option<[u8; 16]>,
) -> Msg {
    let mut op_stream = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        op_stream.extend_from_slice(&frame(msg::opcode(op), 10 + index as u16, &body(op)));
    }
    let request = Msg::Tcompound { num_ops: ops.len() as u16, op_stream };
    let exts = Exts { operation_id: op_id.as_ref(), ..Exts::default() };
    let mut packet = client
        .seal_lane(MeshLane::Metadata, wire::TCOMPOUND, tag, [0u8; 8], &exts, &body(&request), 0)
        .expect("client seals compound");
    let mut factotum = MockFactotum;
    let replies = server
        .handle_packet(&mut packet, vfs, 0, &mut factotum)
        .expect("server handles compound");
    let mut reply = replies.into_iter().next().expect("compound reply");
    let verified = client
        .open_lane(MeshLane::Metadata, Unverified::new(&mut reply, 8192).expect("frames"), 0, true)
        .expect("client opens compound reply");
    msg::decode_body(verified.header().typ, verified.body()).expect("compound reply decodes")
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn policy(seq: u64, burst_bytes: u32, sustained_bps: u64, max_iops: u32) -> RbacPolicyHandle {
    let domain_hash = [0u8; 16];
    let rules = vec![
        ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow: PermMask::WALK
                .union(PermMask::CREATE)
                .union(PermMask::REMOVE)
                .union(PermMask::STAT)
                .union(PermMask::READ),
            guard_deny: PermMask::EMPTY,
        },
        ScopeRuleEntry {
            scope_id: 1,
            role_id: 1,
            allow: PermMask::WALK
                .union(PermMask::READ)
                .union(PermMask::WRITE)
                .union(PermMask::CREATE)
                .union(PermMask::REMOVE)
                .union(PermMask::STREAM),
            guard_deny: PermMask::EMPTY,
        },
    ];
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
            scope_id: 1,
            parent_scope_id: 0,
            canon_path: "/hello".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/hello"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        },
    ];
    let principals = vec![PrincipalRecord {
        provider_slot: 0,
        flags: 1,
        uid: uid(1001),
        mapped_uid: uid(1001),
        projected_groups: IdSet64::new(),
        active_roles: vec![1],
        overrides: Vec::new(),
    }];
    let quota = QuotaPolicy {
        profiles: vec![
            QuotaProfile::unlimited(),
            QuotaProfile::default_anon(),
            QuotaProfile {
                sustained_bps,
                burst_bytes,
                max_iops,
                max_stateful_fids: 8,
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
            principal_uid: 1001,
            quota_id: QuotaProfileId(2),
        }],
    };
    let policy = DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 0,
            anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
            anon_flags: 0,
            anon_role_id: None,
            domain_hash,
            provider_count: 1,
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
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: domain_hash,
            group_ceiling: IdSet64::new(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: Vec::new(),
            max_crl_staleness_sec: 0,
        }],
        claims: Vec::new(),
        scopes,
        scope_role_rules: rules,
        principals,
        projections: vec![],
        quota,
        directory: DirectoryLabels {
            sequence: 1,
            digest: [0u8; 32],
            user_labels: Vec::new(),
            group_labels: Vec::new(),
            block_len: 56,
        },
    };
    Arc::new(Lock::new("rbac-policy", policy))
}

#[test]
fn compound_quota_refusal_is_status_122_zero_effect_then_retries_same_id() {
    let (mut server, mut client) = feature_session(FEAT_OPERATION_ID);
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    let policy_handle = policy(7, 1, 1, 100);
    server.set_rbac_policy(Arc::clone(&policy_handle));
    server
        .set_verified_identity(port::quota_enforcer::VerifiedIdentity::domain_member(
            0,
            uid(1001),
            uid(1001),
            7,
        ))
        .unwrap();
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client, &mut server, &mut vfs, 1);
    // Seed an existing FID_CURRENT table entry that must not be clunked by a
    // refused compound.
    attach(&mut client, &mut server, &mut vfs, port::chan::FID_CURRENT);

    let ops = vec![
        Msg::Twalk { fid: 1, newfid: port::chan::FID_CURRENT, wname: vec![b"hello".to_vec()] },
        Msg::Topen { fid: port::chan::FID_CURRENT, mode: OREAD as u8 },
        Msg::Tread { fid: port::chan::FID_CURRENT, offset: 0, count: 5 },
    ];
    match compound_rpc(&mut client, &mut server, &mut vfs, 20, &ops, Some(OP_ID)) {
        Msg::Rcompound { num_completed, status, result_stream } => {
            assert_eq!(num_completed, 0);
            assert_eq!(status, COMPOUND_EQUOTA);
            assert!(result_stream.is_empty());
        }
        other => panic!("expected Rcompound quota refusal, got {other:?}"),
    }
    // No clunk_current/FID effect: the pre-existing FID_CURRENT attach lives.
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TSTAT,
        21,
        &Exts::default(),
        &Msg::Tstat { fid: port::chan::FID_CURRENT },
    ) {
        Msg::Rstat { .. } => {}
        other => panic!("FID_CURRENT was clobbered by refused compound: {other:?}"),
    }
    assert_eq!(vfs.open_format_of(2), None, "no VFS open effect on quota refusal");

    // Raise the local allowance and retry the same script with the same ID.
    {
        let node = port::mcslock::LockNode::new();
        let mut p = policy_handle.lock(&node);
        p.header.policy_seq = 8;
        p.quota.profiles[2].sustained_bps = 1_000_000_000;
        p.quota.profiles[2].burst_bytes = 1_000_000;
        p.quota.profiles[2].max_iops = 100;
        p.quota.profiles[2].flags = 0;
    }
    match compound_rpc(&mut client, &mut server, &mut vfs, 22, &ops, Some(OP_ID)) {
        Msg::Rcompound { num_completed, status, result_stream } => {
            assert_eq!((num_completed, status), (3, COMPOUND_OK));
            assert!(!result_stream.is_empty());
        }
        other => panic!("expected compound success after allowance raise, got {other:?}"),
    }
    // A completed duplicate is answered before fresh quota/RBAC admission,
    // even after the successor policy narrows the allowance.
    {
        let node = port::mcslock::LockNode::new();
        let mut p = policy_handle.lock(&node);
        p.header.policy_seq = 9;
        p.quota.profiles[2].sustained_bps = 1;
        p.quota.profiles[2].burst_bytes = 1;
        p.quota.profiles[2].flags = 2;
    }
    match compound_rpc(&mut client, &mut server, &mut vfs, 24, &ops, Some(OP_ID)) {
        Msg::Rcompound { num_completed, status, .. } => {
            assert_eq!((num_completed, status), (3, COMPOUND_OK));
        }
        other => panic!("completed compound replay must bypass fresh quota, got {other:?}"),
    }
    // Same ID with a different script conflicts before any effect.
    let mut changed = ops.clone();
    changed[2] = Msg::Tread { fid: port::chan::FID_CURRENT, offset: 0, count: 4 };
    match compound_rpc(&mut client, &mut server, &mut vfs, 23, &changed, Some(OP_ID)) {
        Msg::Rerror { ename } => assert_eq!(ename, ERR_CONFLICT.as_bytes()),
        other => panic!("expected conflict, got {other:?}"),
    }
}

#[test]
fn session_operation_ids_require_replay_conflict_and_legacy_refusal() {
    let (mut server, mut client) = feature_session(FEAT_OPERATION_ID);
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client, &mut server, &mut vfs, 1);
    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 1, 2, b"hello"), Msg::Rwalk { .. }));

    // Missing ID on a mutator refuses before effect.
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        30,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
    ) {
        Msg::Rerror { ename } => assert_eq!(ename, ERR_REQUIRED.as_bytes()),
        other => panic!("expected required refusal, got {other:?}"),
    }
    // Non-mutating operation with ID is rejected.
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TSTAT,
        31,
        &Exts { operation_id: Some(&OP_ID), ..Exts::default() },
        &Msg::Tstat { fid: 2 },
    ) {
        Msg::Rerror { ename } => assert_eq!(ename, ERR_INVALID.as_bytes()),
        other => panic!("expected invalid refusal, got {other:?}"),
    }
    // Valid Topen with ID succeeds once; replay with same ID and new tag
    // returns Ropen rather than executing again on the now-open fid.
    let open_exts = Exts { operation_id: Some(&OP_ID), ..Exts::default() };
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        32,
        &open_exts,
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
    ) {
        Msg::Ropen { .. } => {}
        other => panic!("expected Ropen, got {other:?}"),
    }
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        33,
        &open_exts,
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
    ) {
        Msg::Ropen { .. } => {}
        other => panic!("expected semantic replay Ropen, got {other:?}"),
    }
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        34,
        &open_exts,
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
    ) {
        Msg::Rerror { ename } => assert_eq!(ename, ERR_CONFLICT.as_bytes()),
        other => panic!("expected conflict, got {other:?}"),
    }
    // Write replay does not invoke the backend twice.
    let write_id = [0x44u8; 16];
    let write_exts = Exts { operation_id: Some(&write_id), ..Exts::default() };
    let write = Msg::Twrite { fid: 2, offset: 0, data: b"new".to_vec() };
    for tag in [35, 36] {
        match one_rpc_ext(&mut client, &mut server, &mut vfs, wire::TWRITE, tag, &write_exts, &write) {
            Msg::Rwrite { count } => assert_eq!(count, 3),
            other => panic!("expected Rwrite, got {other:?}"),
        }
    }
    assert_eq!(vfs.write_calls(), 1, "replayed write must not call backend again");

    // Old feature without negotiated bit 6 rejects a recognized ID record.
    let (mut old_server, mut old_client) = feature_session(0);
    let mut old_vfs = SimpleVfs::new();
    old_vfs.add_file(b"hello", b"hello");
    attach(&mut old_client, &mut old_server, &mut old_vfs, 1);
    assert!(matches!(walk(&mut old_client, &mut old_server, &mut old_vfs, 1, 2, b"hello"), Msg::Rwalk { .. }));
    let old_request = Msg::Topen { fid: 2, mode: OREAD as u8 };
    let mut packet = old_client
        .seal(wire::TOPEN, 40, [0u8; 8], &open_exts, &body(&old_request), 0)
        .expect("old client seals");
    let mut factotum = MockFactotum;
    let refused = old_server.handle_packet(&mut packet, &mut old_vfs, 0, &mut factotum);
    assert!(refused.is_err(), "old-feature recognized operation ID must refuse before effect");
    assert_eq!(old_vfs.open_format_of(2), None, "no effect on refused old-feature open");
}

struct SharedIo {
    records: std::sync::Mutex<Vec<Vec<u8>>>,
    barriers: std::sync::atomic::AtomicUsize,
    committed: std::sync::atomic::AtomicUsize,
    fail_barrier_at: std::sync::atomic::AtomicUsize,
}

impl SharedIo {
    fn new(fail_barrier_at: usize) -> Arc<SharedIo> {
        Arc::new(SharedIo {
            records: std::sync::Mutex::new(Vec::new()),
            barriers: std::sync::atomic::AtomicUsize::new(0),
            committed: std::sync::atomic::AtomicUsize::new(0),
            fail_barrier_at: std::sync::atomic::AtomicUsize::new(fail_barrier_at),
        })
    }
    fn handle(self: &Arc<Self>) -> Box<dyn OperationJournalIo> {
        Box::new(IoHandle(Arc::clone(self)))
    }
    fn crash_records(&self) -> Vec<Vec<u8>> {
        let n = self.committed.load(std::sync::atomic::Ordering::SeqCst);
        self.records.lock().unwrap()[..n].to_vec()
    }
}

struct IoHandle(Arc<SharedIo>);

impl OperationJournalIo for IoHandle {
    fn append(&mut self, record: &[u8]) -> Result<(), &'static str> {
        self.0.records.lock().unwrap().push(record.to_vec());
        Ok(())
    }
    fn barrier(&mut self) -> Result<(), &'static str> {
        use std::sync::atomic::Ordering;
        let n = self.0.barriers.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.0.fail_barrier_at.load(Ordering::SeqCst) {
            return Err("operation journal: barrier failed");
        }
        let len = self.0.records.lock().unwrap().len();
        self.0.committed.store(len, Ordering::SeqCst);
        Ok(())
    }
    fn records(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        Ok(self.0.records.lock().unwrap().clone())
    }
}

#[test]
fn completion_barrier_failure_fences_then_reconciles_applied_backend_without_reapply() {
    let (mut server, mut client) = feature_session(FEAT_OPERATION_ID);
    let io = SharedIo::new(4);
    server.set_operation_journal_io(io.handle());
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"hello", b"hello");
    attach(&mut client, &mut server, &mut vfs, 1);
    assert!(matches!(walk(&mut client, &mut server, &mut vfs, 1, 2, b"hello"), Msg::Rwalk { .. }));
    let open_id = [0x51u8; 16];
    match one_rpc_ext(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TOPEN,
        50,
        &Exts { operation_id: Some(&open_id), ..Exts::default() },
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
    ) {
        Msg::Ropen { .. } => {}
        other => panic!("open: {other:?}"),
    }
    // Reset barrier counter so the write's intent barrier is #1 and its
    // completion barrier is #2 (fails after effect).
    let write_id = [0x52u8; 16];
    let write_exts = Exts { operation_id: Some(&write_id), ..Exts::default() };
    let write = Msg::Twrite { fid: 2, offset: 0, data: b"once".to_vec() };
    match one_rpc_ext(&mut client, &mut server, &mut vfs, wire::TWRITE, 51, &write_exts, &write) {
        Msg::Rerror { ename } => {
            assert_eq!(ename, b"operation journal: session fenced");
        }
        other => panic!("expected fence error, got {other:?}"),
    }
    assert_eq!(vfs.write_calls(), 1, "effect applied once before completion failure");
    assert!(server.operation_journal().is_fenced());

    // Fresh session with preserved identity replays committed records and
    // reconciles the unresolved intent through the backend, returning the
    // same semantic reply without a second write.
    let (mut server2, mut client2) = feature_session(FEAT_OPERATION_ID);
    server2
        .set_operation_identity(server.export_id(), server.logical_session_id())
        .unwrap();
    let io2 = SharedIo::new(usize::MAX);
    let committed = io.crash_records();
    server2.replay_operation_journal(&committed, io2.handle()).unwrap();
    // Re-attach the same FID path on the fresh session; the backend object
    // (SimpleVfs) already carries the applied operation result.
    attach(&mut client2, &mut server2, &mut vfs, 1);
    assert!(matches!(walk(&mut client2, &mut server2, &mut vfs, 1, 2, b"hello"), Msg::Rwalk { .. }));
    let fresh_open = [0x53u8; 16];
    match one_rpc_ext(
        &mut client2,
        &mut server2,
        &mut vfs,
        wire::TOPEN,
        59,
        &Exts { operation_id: Some(&fresh_open), ..Exts::default() },
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
    ) {
        Msg::Ropen { .. } => {}
        other => panic!("fresh open: {other:?}"),
    }
    match one_rpc_ext(
        &mut client2,
        &mut server2,
        &mut vfs,
        wire::TWRITE,
        60,
        &write_exts,
        &write,
    ) {
        Msg::Rwrite { count } => assert_eq!(count, 4),
        other => panic!("expected reconciled replay Rwrite, got {other:?}"),
    }
    assert_eq!(vfs.write_calls(), 1, "reconciled operation must not reapply");
    let key: OperationKey = OperationKey {
        export_id: server.export_id(),
        logical_session_id: server.logical_session_id(),
        operation_id: write_id,
    };
    assert!(server2.operation_journal().completed_reply(&key).is_some());
}

#[test]
fn backend_support_and_reconcile_contract_defaults_fail_closed() {
    struct Unsupported;
    impl ExportVfs for Unsupported {
        fn root_qid(&self) -> port::dat::Qid {
            port::dat::Qid { path: 1, vers: 0, typ: 0x80 }
        }
        fn walk(&mut self, _: &port::dat::Qid, _: &[u8]) -> core::result::Result<port::dat::Qid, &'static str> {
            Err("no such file")
        }
        fn read(&mut self, _: &port::dat::Qid, _: u64, _: u32) -> core::result::Result<Vec<u8>, &'static str> {
            Ok(Vec::new())
        }
        fn write(&mut self, _: &port::dat::Qid, _: u64, _: &[u8]) -> core::result::Result<u32, &'static str> {
            Err("must not be called")
        }
    }
    let unsupported = Unsupported;
    assert_eq!(unsupported.mutation_support(), MutationSupport::Unsupported);
    let key = OperationKey {
        export_id: [1; 16],
        logical_session_id: [2; 16],
        operation_id: OP_ID,
    };
    let mut unsupported = Unsupported;
    assert_eq!(
        unsupported.reconcile_operation(&key),
        port::operation_journal::ReconcileOutcome::RetryLater
    );
    // SimpleVfs implements the exact contract.
    let mut simple = SimpleVfs::new();
    assert_eq!(simple.mutation_support(), MutationSupport::Idempotent);
    assert_eq!(simple.reconcile_operation(&key), port::operation_journal::ReconcileOutcome::NotApplied);
}
