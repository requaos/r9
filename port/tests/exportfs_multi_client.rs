//! WP-C C4 host coverage for the canonical persistent multi-client export:
//! real `ExportInstance`/`ExportSession`/`ExportVfs`/lease/quota/policy paths
//! over signed canonical publication fixtures.  Only process hooks and the
//! in-memory 9P backend fixture are host stubs; credentials, grants,
//! directory, unified RBAC policy, CRL, witness receipts and authority checks
//! are the production canonical formats.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::Duration;

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, Principal, RootPin, Serial, Subject,
    Uid, VerifiedCrl, directory,
};
use crypto::key::{DalekEd25519, Ed25519Signer, Key};
use crypto::lane::MeshLane;
use crypto::mac::{Blake3, blake3_hash};
use ds::idset64::IdSet64;
use ds::tpht::store::BoxedStore;
use port::chan::NOTAG;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::dat::{Chan, OREAD, ORDWR, OWRITE, QTDIR, QTFILE, Qid};
use port::devcons;
use port::devmnt::{
    self, ClientBootstrapDriver, FactotumRpcChan, Mnt, MntAuthError, MntIo, VERSION9P,
};
use port::exportfs::{CertifiedExport, ExportSession, ExportVfs, ServerBootstrapDriver, SimpleVfs};
use port::features::{FEAT_BURST_FENCED_WRITES, FeatureMask, ServerFeaturePolicy};
use port::fid::VolatilityClass;
use port::lease::{
    LEASE_ACK_ACCEPTED, LEASE_MODE_READ, LEASE_MODE_WRITE, LeaseBroker, LeaseHub, LeaseTable,
};
use port::mcslock::LockNode;
use port::mesh::certified::{
    DETACHED_TTL_MS, DetachedRegistry, ExportConfig, ExportInstance, ExportMode, NamespaceBlueprint,
    ResumeSelector, SelectorRejection, TelemetryMode,
};
use port::mesh::{MeshStatsRegistration, register_stats_connection, unregister_stats_connection};
use port::mesh_stats::OwnerKind;
use port::mesh::chan_vfs::ChanVfs;
use port::quota_enforcer::{
    PrincipalMeterTable, ServingAuthorityKey, VerifiedIdentity, try_registry_table_for_key,
};
use r9_rbac::membership::PolicyLimits;
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    PermMask, PolicyTables, PrincipalRecord, ProviderRecord, QuotaPolicy, QuotaProfile,
    ScopeMode, ScopeRecord, ScopeRuleEntry, SigningParams, encode_signed_policy,
};

const SECRET: [u8; 32] = [0x55; 32];
const WIDE_UID: u64 = 4_294_967_301;
const GROUP_IMPORT: u64 = 64;
const GROUP_EXTRA: u64 = 65;
const NOW_UNIX: u64 = 1_800_000_000;
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 1 << 20, referenced_bytes: 4 << 20, sets: GROUP_LIMITS };

static TEST_LOCK: Mutex<()> = Mutex::new(());
static TEST_TICKS: AtomicU64 = AtomicU64::new(0);
static TEST_UNIX: AtomicU64 = AtomicU64::new(NOW_UNIX);
static TEST_USER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------
// Host process hooks and clocks
// ---------------------------------------------------------------------------

fn stub_current_user() -> Vec<u8> {
    TEST_USER.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn stub_set_user(user: Vec<u8>) {
    *TEST_USER.lock().unwrap_or_else(|p| p.into_inner()) = user;
}

fn stub_clock() -> Option<devcons::BinTime> {
    let secs = TEST_UNIX.load(Ordering::Relaxed);
    let ticks = TEST_TICKS.load(Ordering::Relaxed);
    Some(devcons::BinTime { nsec: secs.saturating_mul(1_000_000_000), ticks, hz: 1000 })
}

static NEXT_CPU_ID: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static THREAD_CPU_ID: usize = NEXT_CPU_ID.fetch_add(1, Ordering::Relaxed) % 64;
}
fn arch_cpu() -> usize {
    THREAD_CPU_ID.with(|id| *id)
}
fn arch_cpus() -> usize {
    1
}
fn arch_irq_save() -> usize {
    0
}
fn arch_irq_restore(_: usize) {}
fn arch_noop() {}
fn arch_noop_cpu(_: usize) {}
fn arch_noop_flush(_: Option<usize>) {}
fn arch_ticks() -> u64 {
    TEST_TICKS.load(Ordering::Relaxed)
}
fn arch_cycles() -> u64 {
    0
}

static TEST_ARCH: port::smp::SmpArch = port::smp::SmpArch {
    current_cpu_id: arch_cpu,
    num_online_cpus: arch_cpus,
    irq_save_disable: arch_irq_save,
    irq_restore: arch_irq_restore,
    send_resched_ipi: arch_noop_cpu,
    send_shootdown_ipi: arch_noop_cpu,
    local_tlb_flush: arch_noop_flush,
    ticks: arch_ticks,
    cycles: arch_cycles,
    prepare_block: arch_noop,
};

fn serial() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        port::smp::register_arch(&TEST_ARCH);
        devcons::set_pid_hook(|| 42);
        devcons::set_user_hooks(devcons::UserHooks {
            current: stub_current_user,
            set: stub_set_user,
        });
        devcons::set_clock_hook(stub_clock);
        port::lease::set_lease_wait_hook(|| std::thread::sleep(Duration::from_millis(1)));
    });
    stub_set_user(b"alice".to_vec());
    TEST_TICKS.store(0, Ordering::Relaxed);
    TEST_UNIX.store(NOW_UNIX, Ordering::Relaxed);
    guard
}

fn set_ticks(ms: u64) {
    TEST_TICKS.store(ms, Ordering::Relaxed);
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

// ---------------------------------------------------------------------------
// Canonical signed publication fixtures
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TestAuthority {
    domain_name: String,
    domain: Domain,
    seed: [u8; 32],
    root: RootPin,
    witness_seed: [u8; 32],
    witness_pub: [u8; 32],
}

impl TestAuthority {
    fn new(tag: u8) -> TestAuthority {
        let seed = [tag.wrapping_mul(7).wrapping_add(3); 32];
        let witness_seed = [tag.wrapping_mul(11).wrapping_add(5); 32];
        let domain_name = alloc_string(tag);
        let domain = Domain::from_name(&domain_name);
        let root = RootPin {
            domain,
            key: AuthorityKey {
                issuer_id: IssuerId::new([tag.wrapping_add(1); 16]).unwrap(),
                kid: KeyId::new(5).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
            },
        };
        let witness_pub = DalekEd25519.pubkey_from_seed(&witness_seed);
        TestAuthority { domain_name, domain, seed, root, witness_seed, witness_pub }
    }
}

fn alloc_string(tag: u8) -> String {
    format!("multi-test-{tag}.example")
}

#[derive(Clone)]
struct Bundle {
    users: Vec<u8>,
    signature: Vec<u8>,
    policy: Vec<u8>,
    crl: Vec<u8>,
    receipt: Vec<u8>,
    policy_seq: u64,
    epoch: u16,
    published_unix: u64,
}

impl Bundle {
    fn publication(
        &self,
        authority: &TestAuthority,
        epoch_floor: u16,
        now: u64,
    ) -> Arc<port::mesh::certified::PublicationState> {
        port::mesh::certified::PublicationState::from_artifacts(
            String::from("/unused/pub"),
            String::from("/unused/receipt"),
            epoch_floor,
            authority.witness_pub,
            &self.receipt,
            &self.users,
            &self.signature,
            &self.policy,
            &self.crl,
            now,
        )
        .expect("canonical publication verifies")
    }
}

fn users_body(uid_value: u64, name: &str) -> Vec<u8> {
    format!(
        "{}:{}::\ng{}:import::\ng{}:extra::\n",
        uid_value, name, GROUP_IMPORT, GROUP_EXTRA
    )
    .into_bytes()
}

fn pin_history_digest(pin: &RootPin) -> [u8; 32] {
    let mut h = Blake3::new();
    h.update(b"r9 publication pins\0");
    h.update(&pin.domain.0);
    h.update(pin.key.issuer_id.as_bytes());
    for p in [pin] {
        h.update(&p.key.kid.get().to_le_bytes());
        h.update(&p.key.ed25519_pub);
    }
    h.finalize()
}

fn sign_receipt(
    checkpoint: r9_identity_store::Checkpoint,
    witness_seed: &[u8; 32],
) -> Vec<u8> {
    const MAGIC: &[u8; 8] = b"R9ACK\0\0\0";
    const LABEL: &[u8] = b"r9 publication witness\0";
    const PAIR_LEN: usize = 66 + 16 + 96 + 4;
    fn put_pin(out: &mut Vec<u8>, value: RootPin) {
        out.extend_from_slice(&value.domain.0);
        out.extend_from_slice(value.key.issuer_id.as_bytes());
        out.extend_from_slice(&value.key.kid.get().to_le_bytes());
        out.extend_from_slice(&value.key.ed25519_pub);
    }
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&checkpoint.pins.count.to_le_bytes());
    out.extend_from_slice(&checkpoint.pins.digest);
    out.push(u8::from(checkpoint.pair.is_some()));
    if let Some(pair) = checkpoint.pair {
        put_pin(&mut out, pair.signer);
        out.extend_from_slice(&pair.directory_sequence.to_le_bytes());
        out.extend_from_slice(&pair.policy_sequence.to_le_bytes());
        out.extend_from_slice(&pair.signature_digest);
        out.extend_from_slice(&pair.users_digest);
        out.extend_from_slice(&pair.policy_digest);
        out.extend_from_slice(&pair.issued_epoch.to_le_bytes());
        out.extend_from_slice(&pair.min_valid_epoch.to_le_bytes());
    } else {
        out.extend_from_slice(&[0; PAIR_LEN]);
    }
    let crl = checkpoint.crl;
    put_pin(&mut out, crl.signer);
    out.extend_from_slice(&crl.fields.seq.to_le_bytes());
    out.extend_from_slice(&crl.fields.min_valid_epoch.to_le_bytes());
    out.extend_from_slice(&crl.fields.current_epoch.to_le_bytes());
    out.extend_from_slice(&crl.digest);
    out.extend_from_slice(&crl.published_unix.to_le_bytes());
    let sig = DalekEd25519.sign(witness_seed, LABEL, &blake3_hash(&out));
    out.extend_from_slice(&sig);
    out
}

#[derive(Clone)]
struct PolicyConfig {
    seq: u64,
    dir_seq: u64,
    crl_seq: u64,
    epoch: u16,
    published_unix: u64,
    scopes: Vec<(&'static str, u16, u16)>, // path, parent scope id, stateless epoch
    rules: Vec<(u16, u16, PermMask, PermMask)>, // scope, role, allow, guard_deny
    quota: QuotaPolicy,
    projected_groups: IdSet64,
    provider_ceiling: IdSet64,
    users: Vec<u8>,
    revoked_uids: Vec<u64>,
    revoked_serials: Vec<(IssuerId, Vec<u64>)>,
    include_principal: bool,
}

fn base_scopes() -> Vec<(&'static str, u16, u16)> {
    vec![
        ("/", 0, 1),
        ("/dir", 0, 1),
        ("/moved", 0, 1),
        ("/bps", 0, 1),
        ("/iops", 0, 1),
        ("/fids", 0, 1),
        ("/file", 0, 1),
        ("/tree", 0, 1),
    ]
}

fn allow_all_rules() -> Vec<(u16, u16, PermMask, PermMask)> {
    (0..base_scopes().len() as u16)
        .map(|scope| (scope, 1, PermMask::ALL_V1, PermMask::EMPTY))
        .collect()
}

impl PolicyConfig {
    fn base(uid_value: u64) -> PolicyConfig {
        let groups = set(&[GROUP_IMPORT, GROUP_EXTRA]);
        PolicyConfig {
            seq: 1,
            dir_seq: 1,
            crl_seq: 1,
            epoch: 10,
            published_unix: NOW_UNIX,
            scopes: base_scopes(),
            rules: allow_all_rules(),
            quota: QuotaPolicy::default(),
            projected_groups: groups.clone(),
            provider_ceiling: groups,
            users: users_body(uid_value, "alice"),
            revoked_uids: Vec::new(),
            revoked_serials: Vec::new(),
            include_principal: true,
        }
    }
}

fn make_bundle(authority: &TestAuthority, cfg: &PolicyConfig) -> Bundle {
    let signature = directory::sign(&authority.root, cfg.dir_seq, &cfg.users, &authority.seed)
        .expect("directory signs");
    let directory = directory::VerifiedDirectory::verify(
        &signature,
        &cfg.users,
        &authority.root,
        1,
    )
    .expect("directory verifies");
    let scopes: Vec<ScopeRecord> = cfg
        .scopes
        .iter()
        .enumerate()
        .map(|(index, (path, parent, stateless_epoch))| ScopeRecord {
            scope_id: index as u16,
            parent_scope_id: *parent,
            canon_path: (*path).to_string(),
            path_hash64: scope_path_hash64(&authority.domain.0, path),
            scope_mode: if index == 0 {
                ScopeMode::PosixGroupSet
            } else {
                ScopeMode::ExplicitAcl
            },
            stateless_epoch: *stateless_epoch,
            flags: 0,
        })
        .collect();
    let rules = cfg
        .rules
        .iter()
        .map(|(scope_id, role_id, allow, guard_deny)| ScopeRuleEntry {
            scope_id: *scope_id,
            role_id: *role_id,
            allow: *allow,
            guard_deny: *guard_deny,
        })
        .collect();
    let principals = if cfg.include_principal {
        vec![PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid(WIDE_UID),
            mapped_uid: uid(WIDE_UID),
            projected_groups: cfg.projected_groups.clone(),
            active_roles: vec![1],
            overrides: Vec::new(),
        }]
    } else {
        Vec::new()
    };
    let tables = PolicyTables {
        domain_hash: authority.domain.0,
        anon_perm_ceiling: PermMask::EMPTY,
        anon_role: None,
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: authority.domain.0,
            group_ceiling: cfg.provider_ceiling.clone(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: Vec::new(),
            max_crl_staleness_sec: 0,
        }],
        claims: Vec::new(),
        scopes,
        scope_role_rules: rules,
        principals,
        projections: Vec::new(),
        quota: cfg.quota.clone(),
    };
    let params = SigningParams {
        issuer_kid: authority.root.key.kid.get(),
        flags: 0,
        policy_seq: cfg.seq,
        issued_epoch: cfg.epoch,
        min_valid_epoch: 1,
    };
    let policy = encode_signed_policy(&DalekEd25519, &authority.seed, &tables, &directory, &params)
        .expect("policy signs");
    let revoked_uids = set(&cfg.revoked_uids);
    let mut serial_sets: Vec<(IssuerId, Vec<u64>)> = cfg.revoked_serials.clone();
    serial_sets.sort_by_key(|(id, _)| *id);
    let serial_frames: Vec<(IssuerId, IdSet64)> = serial_sets
        .iter()
        .filter(|(_, serials)| !serials.is_empty())
        .map(|(id, serials)| (*id, set(serials)))
        .collect();
    let serial_refs: Vec<(IssuerId, &IdSet64)> =
        serial_frames.iter().map(|(id, s)| (*id, s)).collect();
    let fields = CrlFields { seq: cfg.crl_seq, min_valid_epoch: 1, current_epoch: cfg.epoch };
    let crl = fields
        .sign(&authority.root, &revoked_uids, &serial_refs, &authority.seed)
        .expect("crl signs");
    let pair = r9_identity_store::PairFloor {
        signer: authority.root,
        directory_sequence: cfg.dir_seq,
        signature_digest: blake3_hash(&signature),
        users_digest: *directory.digest(),
        policy_sequence: cfg.seq,
        policy_digest: blake3_hash(&policy),
        issued_epoch: cfg.epoch,
        min_valid_epoch: 1,
    };
    let crl_floor = r9_identity_store::CrlFloor {
        signer: authority.root,
        fields,
        digest: blake3_hash(&crl),
        published_unix: cfg.published_unix,
    };
    let checkpoint = r9_identity_store::Checkpoint {
        pins: r9_identity_store::PinHistory {
            count: 1,
            digest: pin_history_digest(&authority.root),
        },
        pair: Some(pair),
        crl: crl_floor,
    };
    let receipt = sign_receipt(checkpoint, &authority.witness_seed);
    assert_eq!(
        r9_identity_store::verify_receipt(&receipt, &authority.witness_pub).expect("receipt"),
        checkpoint
    );
    Bundle {
        users: cfg.users.clone(),
        signature: signature.to_vec(),
        policy,
        crl,
        receipt,
        policy_seq: cfg.seq,
        epoch: cfg.epoch,
        published_unix: cfg.published_unix,
    }
}

fn export_config(_authority: &TestAuthority, mode: ExportMode, telemetry: TelemetryMode) -> ExportConfig {
    ExportConfig {
        port: 564,
        profile: "profile".to_string(),
        rpc_path: "/mnt/factotum/rpc".to_string(),
        user: "alice".to_string(),
        uid: uid(WIDE_UID),
        epoch_floor: 1,
        publication_dir: "/unused/pub".to_string(),
        receipt: "/unused/receipt".to_string(),
        witness_pubkey_file: "/unused/witness".to_string(),
        root: "/".to_string(),
        mode,
        telemetry,
        quota: None,
    }
}

fn empty_blueprint() -> NamespaceBlueprint {
    NamespaceBlueprint { slash: b"/".to_vec(), dot: b"/".to_vec(), mounts: Vec::new() }
}

fn new_hub() -> Arc<LeaseHub<BoxedStore<8>>> {
    Arc::new(LeaseHub::new(LeaseTable::new(256).expect("lease table")))
}

struct Rig {
    authority: TestAuthority,
    bundle: Bundle,
    instance: Arc<ExportInstance>,
    hub: Option<Arc<LeaseHub<BoxedStore<8>>>>,
    backend: MockBackend,
    mnt: Arc<Mnt>,
    quota: Arc<PrincipalMeterTable>,
}

impl Rig {
    fn new(tag: u8, cfg: &PolicyConfig, mode: ExportMode) -> Rig {
        Rig::with_components(
            TestAuthority::new(tag),
            cfg,
            mode,
            TelemetryMode::None,
            Arc::new(PrincipalMeterTable::new()),
            Some(new_hub()),
        )
    }

    fn with_components(
        authority: TestAuthority,
        cfg: &PolicyConfig,
        mode: ExportMode,
        telemetry: TelemetryMode,
        quota: Arc<PrincipalMeterTable>,
        hub: Option<Arc<LeaseHub<BoxedStore<8>>>>,
    ) -> Rig {
        let bundle = make_bundle(&authority, cfg);
        let publication = bundle.publication(&authority, 1, NOW_UNIX);
        let lease: Option<Arc<dyn LeaseBroker>> =
            hub.as_ref().map(|h| Arc::clone(h) as Arc<dyn LeaseBroker>);
        let instance = ExportInstance::from_components(
            export_config(&authority, mode, telemetry),
            empty_blueprint(),
            publication,
            Arc::clone(&quota),
            lease,
        )
        .expect("export instance");
        let backend = MockBackend::new();
        let mnt = backend.mnt();
        Rig { authority, bundle, instance, hub, backend, mnt, quota }
    }

    fn vfs(&self) -> Box<dyn ExportVfs> {
        let root = attach_fixture(&self.mnt, b"alice");
        Box::new(ChanVfs::standalone(root, true).expect("chan vfs"))
    }

    fn independent_vfs(&self) -> (MockBackend, Arc<Mnt>, Box<dyn ExportVfs>) {
        let backend = MockBackend::new();
        let mnt = backend.mnt();
        let root = attach_fixture(&mnt, b"alice");
        (backend, mnt, Box::new(ChanVfs::standalone(root, true).expect("chan vfs")))
    }

    fn stage_successor(&self, cfg: &PolicyConfig, now: u64) -> port::Result<port::mesh::certified::StagedPublication> {
        let bundle = make_bundle(&self.authority, cfg);
        self.instance.publication().stage_successor_artifacts(
            &bundle.receipt,
            &bundle.users,
            &bundle.signature,
            &bundle.policy,
            &bundle.crl,
            now,
        )
    }

    fn install_successor(&mut self, cfg: &PolicyConfig, now_ms: u64) -> port::Result<port::mesh::certified::SuccessorOutcome> {
        let bundle = make_bundle(&self.authority, cfg);
        let staged = self
            .instance
            .publication()
            .stage_successor_artifacts(
                &bundle.receipt,
                &bundle.users,
                &bundle.signature,
                &bundle.policy,
                &bundle.crl,
                NOW_UNIX,
            )
            .expect("stage successor");
        let outcome = self
            .instance
            .step_install_staged(staged, NOW_UNIX, now_ms)
            .expect("install successor");
        self.bundle = bundle;
        Ok(outcome)
    }

    fn identity(&self) -> VerifiedIdentity {
        VerifiedIdentity::domain_member(0, uid(WIDE_UID), uid(WIDE_UID), self.bundle.policy_seq)
            .with_granted_groups(set(&[GROUP_IMPORT, GROUP_EXTRA]))
    }
}

// ---------------------------------------------------------------------------
// Minimal 9P backend fixture (real devmnt Mnt + real ChanVfs)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MockNode {
    qid: Qid,
    dir: bool,
    data: Vec<u8>,
    mode: u32,
    owner: Vec<u8>,
}

struct MockFid {
    path: Vec<Vec<u8>>,
    qid: Qid,
    opened: bool,
    mode: u8,
    remove_on_close: bool,
}

struct MockState {
    nodes: BTreeMap<Vec<Vec<u8>>, MockNode>,
    fids: BTreeMap<u32, MockFid>,
    next_qid: u64,
    short_write: Option<usize>,
}

impl MockState {
    fn new() -> MockState {
        let dmdir = 0x8000_0000u32;
        let mut nodes = BTreeMap::new();
        nodes.insert(
            Vec::new(),
            MockNode {
                qid: Qid { path: 1, vers: 0, typ: QTDIR },
                dir: true,
                data: Vec::new(),
                mode: dmdir | 0o755,
                owner: b"alice".to_vec(),
            },
        );
        nodes.insert(
            vec![b"file".to_vec()],
            MockNode {
                qid: Qid { path: 2, vers: 0, typ: QTFILE },
                dir: false,
                data: b"initial-content".to_vec(),
                mode: 0o644,
                owner: b"alice".to_vec(),
            },
        );
        nodes.insert(
            vec![b"dir".to_vec()],
            MockNode {
                qid: Qid { path: 3, vers: 0, typ: QTDIR },
                dir: true,
                data: Vec::new(),
                mode: dmdir | 0o755,
                owner: b"alice".to_vec(),
            },
        );
        nodes.insert(
            vec![b"dir".to_vec(), b"child".to_vec()],
            MockNode {
                qid: Qid { path: 4, vers: 0, typ: QTFILE },
                dir: false,
                data: b"child".to_vec(),
                mode: 0o644,
                owner: b"alice".to_vec(),
            },
        );
        for (name, path, data) in [
            ("bps", 5u64, b"bps".as_slice()),
            ("iops", 6u64, b"iops".as_slice()),
            ("fids", 7u64, b"fids".as_slice()),
            ("tree", 8u64, b"tree".as_slice()),
        ] {
            nodes.insert(
                vec![name.as_bytes().to_vec()],
                MockNode {
                    qid: Qid { path, vers: 0, typ: QTFILE },
                    dir: false,
                    data: data.to_vec(),
                    mode: 0o644,
                    owner: b"alice".to_vec(),
                },
            );
        }
        MockState { nodes, fids: BTreeMap::new(), next_qid: 16, short_write: None }
    }

    fn node(&self, path: &[Vec<u8>]) -> Option<&MockNode> {
        self.nodes.get(path)
    }

    fn node_mut(&mut self, path: &[Vec<u8>]) -> Option<&mut MockNode> {
        self.nodes.get_mut(path)
    }

    fn stat_for(&self, path: &[Vec<u8>]) -> Option<Vec<u8>> {
        let node = self.node(path)?;
        let name = path.last().map(|v| v.as_slice()).unwrap_or(b"/");
        let length = if node.dir { 0 } else { node.data.len() as u64 };
        Some(stat_record_with(name, node.qid, node.mode, length, &node.owner, b"glenda"))
    }

    fn directory_listing(&self, path: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for (key, node) in &self.nodes {
            if key.len() == path.len() + 1 && key.starts_with(path) {
                let name = key.last().map(|v| v.as_slice()).unwrap_or(b"");
                let length = if node.dir { 0 } else { node.data.len() as u64 };
                out.extend_from_slice(&stat_record_with(
                    name,
                    node.qid,
                    node.mode,
                    length,
                    &node.owner,
                    b"glenda",
                ));
            }
        }
        out
    }

    fn remove_tree(&mut self, path: &[Vec<u8>]) {
        self.nodes.retain(|k, _| !(k.as_slice() == path || k.starts_with(path)));
    }

    fn rename_tree(&mut self, old: &[Vec<u8>], new: &[Vec<u8>]) {
        let keys: Vec<Vec<Vec<u8>>> = self
            .nodes
            .keys()
            .filter(|k| k.as_slice() == old || k.starts_with(old))
            .cloned()
            .collect();
        let mut moved = Vec::new();
        for key in keys {
            let node = self.nodes.remove(&key).unwrap();
            let mut next = new.to_vec();
            next.extend_from_slice(&key[old.len()..]);
            moved.push((next, node));
        }
        for (key, node) in moved {
            self.nodes.insert(key, node);
        }
        for fid in self.fids.values_mut() {
            if fid.path.as_slice() == old || fid.path.starts_with(old) {
                let mut next = new.to_vec();
                next.extend_from_slice(&fid.path[old.len()..]);
                fid.path = next;
            }
        }
    }

    fn parse_wstat(stat: &[u8]) -> Option<(u32, u64, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> {
        if stat.len() < 43 {
            return None;
        }
        let inner = u16::from_le_bytes([stat[0], stat[1]]) as usize;
        if inner + 2 != stat.len() {
            return None;
        }
        let mode = u32::from_le_bytes(stat[21..25].try_into().ok()?);
        let length = u64::from_le_bytes(stat[33..41].try_into().ok()?);
        let mut pos = 41usize;
        let mut strings = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for slot in &mut strings {
            let end = pos.checked_add(2)?;
            let len = u16::from_le_bytes(stat.get(pos..end)?.try_into().ok()?) as usize;
            let start = end;
            let stop = start.checked_add(len)?;
            *slot = stat.get(start..stop)?.to_vec();
            pos = stop;
        }
        if pos != stat.len() {
            return None;
        }
        Some((
            mode,
            length,
            strings[0].clone(),
            strings[1].clone(),
            strings[2].clone(),
            strings[3].clone(),
        ))
    }
}

struct MockShared {
    state: Mutex<MockState>,
    out: Mutex<VecDeque<u8>>,
}

struct MockIo(Arc<MockShared>);

fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn msg_frame(typ: u8, tag: u16, message: &Msg) -> Vec<u8> {
    let mut body = Vec::new();
    msg::encode_body(message, &mut body).expect("encode message");
    plain_frame(typ, tag, &body)
}

fn error_frame(tag: u16, ename: &str) -> Vec<u8> {
    msg_frame(wire::RERROR, tag, &Msg::Rerror { ename: ename.as_bytes().to_vec() })
}

fn stat_record_with(
    name: &[u8],
    qid: Qid,
    mode: u32,
    length: u64,
    owner: &[u8],
    gid: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(qid.typ);
    out.extend_from_slice(&qid.vers.to_le_bytes());
    out.extend_from_slice(&qid.path.to_le_bytes());
    out.extend_from_slice(&mode.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    for s in [name, owner, gid, owner] {
        out.extend_from_slice(&(s.len() as u16).to_le_bytes());
        out.extend_from_slice(s);
    }
    let inner = (out.len() - 2) as u16;
    out[0..2].copy_from_slice(&inner.to_le_bytes());
    out
}

fn wstat_record(
    name: &[u8],
    mode: u32,
    length: u64,
    owner: &[u8],
    gid: &[u8],
    muid: &[u8],
) -> Vec<u8> {
    let qid = Qid { path: 0, vers: 0, typ: 0 };
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(qid.typ);
    out.extend_from_slice(&qid.vers.to_le_bytes());
    out.extend_from_slice(&qid.path.to_le_bytes());
    out.extend_from_slice(&mode.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    for s in [name, owner, gid, muid] {
        out.extend_from_slice(&(s.len() as u16).to_le_bytes());
        out.extend_from_slice(s);
    }
    let inner = (out.len() - 2) as u16;
    out[0..2].copy_from_slice(&inner.to_le_bytes());
    out
}

fn mock_process(state: &mut MockState, req: &[u8]) -> Vec<u8> {
    if req.len() < 7 {
        return error_frame(0, "mock: short request");
    }
    let typ = req[4];
    let tag = u16::from_le_bytes([req[5], req[6]]);
    let message = match msg::decode_body(typ, &req[7..]) {
        Ok(m) => m,
        Err(_) => return error_frame(tag, "mock: bad message"),
    };
    match message {
        Msg::Tversion { msize, .. } => msg_frame(
            wire::RVERSION,
            tag,
            &Msg::Rversion {
                msize: msize.min(8192),
                version: VERSION9P.to_vec(),
                epoch: None,
                feature_mask: None,
            },
        ),
        Msg::Tattach { fid, aname, .. } => {
            if !aname.is_empty() {
                return error_frame(tag, "mock: nonempty aname");
            }
            let qid = state.node(&[]).unwrap().qid;
            state.fids.insert(
                fid,
                MockFid { path: Vec::new(), qid, opened: false, mode: 0, remove_on_close: false },
            );
            msg_frame(wire::RATTACH, tag, &Msg::Rattach { qid })
        }
        Msg::Twalk { fid, newfid, wname } => {
            let Some(base) = state.fids.get(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            let mut path = base.path.clone();
            let mut qid = base.qid;
            if wname.is_empty() {
                state.fids.insert(
                    newfid,
                    MockFid { path, qid, opened: false, mode: 0, remove_on_close: false },
                );
                return msg_frame(wire::RWALK, tag, &Msg::Rwalk { wqid: Vec::new() });
            }
            let mut qids = Vec::new();
            for name in wname {
                if name.is_empty() || name.contains(&b'/') || name == b"." || name == b".." {
                    return error_frame(tag, "mock: bad walk name");
                }
                let Some(parent) = state.node(&path) else {
                    return error_frame(tag, "file does not exist");
                };
                if !parent.dir {
                    return error_frame(tag, "not a directory");
                }
                let mut next = path.clone();
                next.push(name.clone());
                let Some(node) = state.node(&next) else {
                    return error_frame(tag, "file does not exist");
                };
                qid = node.qid;
                path = next;
                qids.push(qid);
            }
            state.fids.insert(
                newfid,
                MockFid { path, qid, opened: false, mode: 0, remove_on_close: false },
            );
            msg_frame(wire::RWALK, tag, &Msg::Rwalk { wqid: qids })
        }
        Msg::Topen { fid, mode } => {
            let Some(path) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            let dir = node.dir;
            let qid = node.qid;
            let access = u32::from(mode) & port::dat::OMASK;
            if dir && access != OREAD {
                return error_frame(tag, "mock: directory open mode refused");
            }
            if !dir && u32::from(mode) & port::dat::OTRUNC != 0 {
                if access == OREAD {
                    return error_frame(tag, "mock: truncate requires write");
                }
                if let Some(node) = state.node_mut(&path) {
                    node.data.clear();
                    node.qid.vers = node.qid.vers.wrapping_add(1);
                }
            }
            if let Some(fid_state) = state.fids.get_mut(&fid) {
                fid_state.opened = true;
                fid_state.mode = mode;
                fid_state.qid = qid;
                if u32::from(mode) & port::dat::ORCLOSE != 0 {
                    fid_state.remove_on_close = true;
                }
            }
            msg_frame(wire::ROPEN, tag, &Msg::Ropen { qid, iounit: 4096 })
        }
        Msg::Tcreate { fid, name, perm, mode } => {
            if name.is_empty() || name.contains(&b'/') || name.contains(&0) || name == b"." || name == b".." {
                return error_frame(tag, "mock: bad create name");
            }
            let Some(parent) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some(parent_node) = state.node(&parent) else {
                return error_frame(tag, "mock: no such parent");
            };
            if !parent_node.dir {
                return error_frame(tag, "mock: not a directory");
            }
            let mut path = parent.clone();
            path.push(name);
            if state.nodes.contains_key(&path) {
                return error_frame(tag, "mock: file exists");
            }
            let qid_path = state.next_qid;
            state.next_qid += 1;
            let dir = perm & (0x8000_0000u32) != 0;
            let qid = Qid { path: qid_path, vers: 0, typ: if dir { QTDIR } else { QTFILE } };
            state.nodes.insert(
                path.clone(),
                MockNode {
                    qid,
                    dir,
                    data: Vec::new(),
                    mode: if dir { 0x8000_0000u32 | (perm & 0o7777) } else { perm & 0o7777 },
                    owner: b"alice".to_vec(),
                },
            );
            if let Some(fid_state) = state.fids.get_mut(&fid) {
                fid_state.path = path;
                fid_state.qid = qid;
                fid_state.opened = true;
                fid_state.mode = mode;
                if u32::from(mode) & port::dat::ORCLOSE != 0 {
                    fid_state.remove_on_close = true;
                }
            }
            msg_frame(wire::RCREATE, tag, &Msg::Rcreate { qid, iounit: 4096 })
        }
        Msg::Tread { fid, offset, count } => {
            let Some(fid_state) = state.fids.get(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            if !fid_state.opened {
                return error_frame(tag, "mock: file not open");
            }
            if fid_state.mode & (port::dat::OMASK as u8) == OWRITE as u8 {
                return error_frame(tag, "mock: file not open for reading");
            }
            let path = fid_state.path.clone();
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            let all = if node.dir { state.directory_listing(&path) } else { node.data.clone() };
            let start = usize::try_from(offset).unwrap_or(usize::MAX).min(all.len());
            let end = start.saturating_add(count as usize).min(all.len());
            msg_frame(wire::RREAD, tag, &Msg::Rread { data: all[start..end].to_vec() })
        }
        Msg::Twrite { fid, offset, data } => {
            let Some(fid_state) = state.fids.get(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            if !fid_state.opened {
                return error_frame(tag, "mock: file not open");
            }
            let access = fid_state.mode & (port::dat::OMASK as u8);
            if access != OWRITE as u8 && access != ORDWR as u8 {
                return error_frame(tag, "mock: file not open for writing");
            }
            let path = fid_state.path.clone();
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            if node.dir {
                return error_frame(tag, "mock: is a directory");
            }
            let write_len = state.short_write.map(|n| n.min(data.len())).unwrap_or(data.len());
            let start = match usize::try_from(offset) {
                Ok(v) if v <= 64 * 1024 * 1024 => v,
                _ => return error_frame(tag, "mock: offset too large"),
            };
            let end = match start.checked_add(write_len) {
                Some(v) if v <= 64 * 1024 * 1024 => v,
                _ => return error_frame(tag, "mock: offset too large"),
            };
            let Some(node) = state.node_mut(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            if end > node.data.len() {
                node.data.resize(end, 0);
            }
            node.data[start..end].copy_from_slice(&data[..write_len]);
            node.qid.vers = node.qid.vers.wrapping_add(1);
            msg_frame(wire::RWRITE, tag, &Msg::Rwrite { count: write_len as u32 })
        }
        Msg::Tstat { fid } => {
            let Some(path) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some(stat) = state.stat_for(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            msg_frame(wire::RSTAT, tag, &Msg::Rstat { stat })
        }
        Msg::Twstat { fid, stat } => {
            let Some(path) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some((mode, length, name, owner, gid, muid)) = MockState::parse_wstat(&stat) else {
                return error_frame(tag, "mock: malformed stat record");
            };
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            let is_root = path.is_empty();
            let node_dir = node.dir;
            let node_owner = node.owner.clone();
            if !owner.is_empty() && owner != node_owner {
                return error_frame(tag, "permission denied");
            }
            if (!gid.is_empty() && gid != b"glenda") || (!muid.is_empty() && muid != node_owner) {
                return error_frame(tag, "permission denied");
            }
            if mode != u32::MAX {
                let want_dir = mode & 0x8000_0000u32 != 0;
                if want_dir != node_dir || mode & !(0x8000_0000u32 | 0o7777) != 0 {
                    return error_frame(tag, "mock: unsupported mode");
                }
            }
            if node_dir && length != u64::MAX {
                return error_frame(tag, "mock: cannot truncate a directory");
            }
            if is_root && !name.is_empty() {
                return error_frame(tag, "mock: cannot rename root");
            }
            if !name.is_empty()
                && (name.contains(&b'/') || name.contains(&0) || name == b"." || name == b"..")
            {
                return error_frame(tag, "mock: bad wstat name");
            }
            if !name.is_empty() && name != path.last().map(|v| v.as_slice()).unwrap_or(b"") {
                let mut new_path = path[..path.len() - 1].to_vec();
                new_path.push(name.clone());
                if state.nodes.contains_key(&new_path) {
                    return error_frame(tag, "mock: file exists");
                }
                state.rename_tree(&path, &new_path);
            }
            let new_path = if is_root || name.is_empty() {
                path.clone()
            } else {
                let mut p = path[..path.len() - 1].to_vec();
                p.push(name);
                p
            };
            let Some(node) = state.node_mut(&new_path) else {
                return error_frame(tag, "mock: no such file");
            };
            if mode != u32::MAX {
                node.mode = if node_dir { 0x8000_0000u32 | (mode & 0o7777) } else { mode & 0o7777 };
            }
            if length != u64::MAX {
                if length > 64 * 1024 * 1024 {
                    return error_frame(tag, "mock: length too large");
                }
                node.data.resize(length as usize, 0);
                node.qid.vers = node.qid.vers.wrapping_add(1);
            }
            msg_frame(wire::RWSTAT, tag, &Msg::Rwstat)
        }
        Msg::Tremove { fid } => {
            let Some(fid_state) = state.fids.remove(&fid) else {
                return error_frame(tag, "bad fid");
            };
            let path = fid_state.path;
            if path.is_empty() {
                return error_frame(tag, "mock: cannot remove root");
            }
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            if node.dir
                && state.nodes.keys().any(|k| k.len() > path.len() && k.starts_with(path.as_slice()))
            {
                return error_frame(tag, "directory not empty");
            }
            state.remove_tree(&path);
            msg_frame(wire::RREMOVE, tag, &Msg::Rremove)
        }
        Msg::Tclunk { fid } => {
            let Some(fid_state) = state.fids.remove(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            if fid_state.remove_on_close && !fid_state.path.is_empty() {
                let path = fid_state.path;
                let removable = state.node(&path).is_some_and(|node| {
                    !node.dir
                        || !state.nodes.keys().any(|k| k.len() > path.len() && k.starts_with(path.as_slice()))
                });
                if removable {
                    state.remove_tree(&path);
                }
            }
            msg_frame(wire::RCLUNK, tag, &Msg::Rclunk)
        }
        Msg::Tsync { .. } => msg_frame(wire::RSYNC, tag, &Msg::Rsync),
        Msg::Tflush { .. } => msg_frame(wire::RFLUSH, tag, &Msg::Rflush),
        _ => error_frame(tag, "mock: unsupported request"),
    }
}

impl MntIo for MockIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let reply = {
            let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            mock_process(&mut state, buf)
        };
        self.0.out.lock().unwrap_or_else(|p| p.into_inner()).extend(reply);
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        let mut out = self.0.out.lock().unwrap_or_else(|p| p.into_inner());
        if out.is_empty() {
            return Err("mock 9p: no reply");
        }
        let n = out.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = out.pop_front().unwrap();
        }
        Ok(n as u64)
    }
}

struct MockBackend {
    shared: Arc<MockShared>,
}

impl MockBackend {
    fn new() -> MockBackend {
        MockBackend {
            shared: Arc::new(MockShared {
                state: Mutex::new(MockState::new()),
                out: Mutex::new(VecDeque::new()),
            }),
        }
    }

    fn mnt(&self) -> Arc<Mnt> {
        Arc::new(
            Mnt::negotiate(
                Box::new(MockIo(Arc::clone(&self.shared))),
                Box::new(MockIo(Arc::clone(&self.shared))),
                8192,
            )
            .expect("mock mnt negotiate"),
        )
    }

    fn state(&self) -> MutexGuard<'_, MockState> {
        self.shared.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn attach_fixture(mnt: &Arc<Mnt>, user: &[u8]) -> Chan {
    let mut root = devmnt::attach_as(mnt, user, b"").expect("attach fixture");
    root.dev = port::dat::DEV_SD;
    root.path = b"#S/test-export".to_vec();
    root
}

// ---------------------------------------------------------------------------
// Canonical certified session/client helpers
// ---------------------------------------------------------------------------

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
    msg::encode_body(message, &mut out).expect("message encodes");
    out
}

fn feature_exchange(
    epoch: u16,
    server_policy: ServerFeaturePolicy,
    offer: FeatureMask,
    msize: u32,
) -> (ExportSession, Session) {
    let config = TransportConfig { msize, datagram_mesh: false, ..TransportConfig::default() };
    let mut server = ServerBootstrapDriver::with_feature_policy(epoch, config, server_policy);
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, config);
    let tversion = plain_frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: Some(offer),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, &mut factotum).expect("server Tversion");
    match decision {
        Some(port::exportfs::DialectDecision::NativeAead { negotiated_msize }) => {
            assert_eq!(negotiated_msize, msize)
        }
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);
    for step in [
        plain_frame(
            wire::TAUTH,
            1,
            &body(&Msg::Tauth { afid: 7, uname: b"alice".to_vec(), aname: Vec::new() }),
        ),
        plain_frame(
            wire::TWRITE,
            2,
            &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
        ),
        plain_frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 })),
    ] {
        client.absorb(&step);
        let (reply, mut ready, _) =
            server.on_plain_frame(&step, &mut factotum).expect("plain step");
        client.absorb(&reply);
        if let Some(session) = ready.take() {
            let secret = factotum.session_secret().expect("secret");
            return (*session, client.finish(secret));
        }
    }
    panic!("handshake did not finish");
}

#[derive(Clone)]
struct CredentialSpec {
    origin_uid: u64,
    leaf_serial: u64,
    granted: IdSet64,
    static_key: [u8; 32],
    parent: Option<(u64, [u8; 32], [u8; 32])>, // parent serial, parent seed, parent x25519 pub? unused
}

impl CredentialSpec {
    fn direct(serial: u64) -> CredentialSpec {
        CredentialSpec {
            origin_uid: WIDE_UID,
            leaf_serial: serial,
            granted: set(&[GROUP_IMPORT, GROUP_EXTRA]),
            static_key: [0x21; 32],
            parent: None,
        }
    }

    fn with_peer(mut self, peer: u8) -> CredentialSpec {
        self.static_key = [peer; 32];
        self
    }

    fn delegated(leaf_serial: u64, parent_serial: u64) -> CredentialSpec {
        CredentialSpec {
            parent: Some((parent_serial, [0; 32], [0; 32])),
            ..CredentialSpec::direct(leaf_serial)
        }
    }
}

fn credential_bytes(
    authority: &TestAuthority,
    spec: &CredentialSpec,
    epoch: u16,
) -> (Vec<u8>, [u8; 16], CertificateRef, Option<CertificateRef>) {
    let parent_seed = [0x37u8; 32];
    let parent_key = AuthorityKey {
        issuer_id: IssuerId::new([0x38; 16]).unwrap(),
        kid: KeyId::new(9).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&parent_seed),
    };
    let parent_reference = CertificateRef {
        domain: authority.domain,
        issuer_id: authority.root.key.issuer_id,
        serial: Serial::new(spec.parent.as_ref().map(|p| p.0).unwrap_or(1)).unwrap(),
    };
    let leaf_reference = CertificateRef {
        domain: authority.domain,
        issuer_id: spec
            .parent
            .as_ref()
            .map(|_| parent_key.issuer_id)
            .unwrap_or(authority.root.key.issuer_id),
        serial: Serial::new(spec.leaf_serial).unwrap(),
    };
    let leaf_issuer_kid =
        if spec.parent.is_some() { parent_key.kid } else { authority.root.key.kid };
    let leaf_fields = CertificateFields {
        reference: leaf_reference,
        issuer_kid: leaf_issuer_kid,
        subject: Subject::User(uid(spec.origin_uid)),
        static_x25519_pub: spec.static_key,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x41; 32]),
        valid_from: 2,
        expires: 500,
    };
    let leaf_signer = if spec.parent.is_some() { &parent_seed } else { &authority.seed };
    let leaf = BundledCertificate::sign(leaf_fields, &spec.granted, leaf_signer).unwrap();
    let authority_cert = if spec.parent.is_some() {
        let parent_fields = CertificateFields {
            reference: parent_reference,
            issuer_kid: authority.root.key.kid,
            subject: Subject::Authority(parent_key),
            static_x25519_pub: [0x43; 32],
            beacon_signing_pub: [0; 32],
            valid_from: 2,
            expires: 500,
        };
        let parent_bundle =
            BundledCertificate::sign(parent_fields, &set(&[GROUP_IMPORT, GROUP_EXTRA]), &authority.seed)
                .unwrap();
        Some(parent_bundle)
    } else {
        None
    };
    let parsed = ParsedCredential::new(leaf, authority_cert).unwrap();
    let bytes = parsed.to_bytes().unwrap();
    let peer = parsed.leaf().fields.node_id().0;
    let leaf_ref = parsed.leaf().fields.reference;
    let parent_ref = parsed.authority().map(|c| c.fields.reference);
    let _ = epoch;
    (bytes, peer, leaf_ref, parent_ref)
}

fn build_grant(
    authority: &TestAuthority,
    verified: &crypto::identity::VerifiedCredential<'_>,
    effective: &IdSet64,
    token: [u8; 32],
    epoch: u16,
) -> Vec<u8> {
    let mut frame = vec![0u8; effective.encoded_len().unwrap()];
    effective.encode_into(&mut frame).unwrap();
    let mut grant = vec![0u8; 144 + frame.len()];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&(144u32 + frame.len() as u32).to_le_bytes());
    grant[12] = 3;
    grant[14..16].copy_from_slice(&epoch.to_le_bytes());
    let leaf = verified.leaf().fields.reference;
    grant[16..32].copy_from_slice(&leaf.domain.0);
    grant[32..48].copy_from_slice(leaf.issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&leaf.serial.get().to_le_bytes());
    if let Principal::User(_, uid) = verified.principal() {
        grant[56..64].copy_from_slice(&uid.get().to_le_bytes());
    }
    grant[64..80].copy_from_slice(&authority.domain.0);
    let mut h = Blake3::new();
    h.update(b"r9 mesh groups\0");
    h.update(&authority.domain.0);
    h.update(&frame);
    grant[80..112].copy_from_slice(&h.finalize());
    grant[112..144].copy_from_slice(&token);
    grant[144..].copy_from_slice(&frame);
    grant
}

fn build_server_session(
    rig: &Rig,
    connection_id: u32,
    spec: &CredentialSpec,
    token: [u8; 32],
    feature_offer: FeatureMask,
) -> (
    ExportSession,
    Session,
    std::sync::Arc<port::mesh::certified::Authority>,
    Vec<u8>,
    CertifiedExport,
) {
    let (cred_bytes, peer, _, _) =
        credential_bytes(&rig.authority, spec, rig.bundle.epoch);
    let authority = rig
        .instance
        .new_authority(connection_id, NOW_UNIX)
        .expect("authority");
    authority.arm_credential(&cred_bytes);
    let parsed = ParsedCredential::from_bytes(&cred_bytes).expect("credential parse");
    let crl = VerifiedCrl::verify(&rig.bundle.crl, &rig.authority.root, rig.bundle.published_unix())
        .expect("crl verify");
    let state = CrlState::restore(crl);
    let fresh = state.fresh(NOW_UNIX).expect("fresh crl");
    let verified = parsed
        .verify(&rig.authority.root, &spec.static_key, rig.bundle.epoch, &fresh)
        .expect("verified credential");
    let signature = &rig.bundle.signature;
    let users = &rig.bundle.users;
    let labels = r9_rbac::membership::writer::VerifiedLabels::verify_users(
        &rig.authority.root,
        &rig.authority.domain_name,
        signature,
        users,
        1,
    )
    .expect("labels");
    let policy = labels
        .verify_policy(&rig.bundle.policy, rig.bundle.epoch, 1, LIMITS)
        .expect("policy");
    let effective = policy.resolve(0, &verified).expect("effective groups");
    let grant = build_grant(&rig.authority, &verified, effective.effective().1, token, rig.bundle.epoch);
    let (mut server, client) = feature_exchange(
        rig.bundle.epoch,
        ServerFeaturePolicy { supported: feature_offer },
        feature_offer,
        8192,
    );
    server.set_peer(Some(peer), Some(token));
    server.set_quota_table(Arc::clone(&rig.quota));
    server
        .bind_certified(&verified, &effective, &grant, authority.clone())
        .expect("bind certified");
    let binding = server.certified_binding().expect("binding");
    (server, client, authority, cred_bytes, binding)
}

impl Bundle {
    fn published_unix(&self) -> u64 {
        self.published_unix
    }
}

fn admit(
    rig: &Rig,
    connection_id: u32,
    spec: &CredentialSpec,
    token: [u8; 32],
) -> (Session, u32, u32, CertifiedExport) {
    let (client, conn, binding) =
        admit_with_vfs(rig, connection_id, spec, token, 0, rig.vfs());
    (client, conn, conn, binding)
}

fn admit_with_vfs(
    rig: &Rig,
    connection_id: u32,
    spec: &CredentialSpec,
    token: [u8; 32],
    feature_offer: FeatureMask,
    vfs: Box<dyn ExportVfs>,
) -> (Session, u32, CertifiedExport) {
    let (server, client, authority, _, binding) =
        build_server_session(rig, connection_id, spec, token, feature_offer);
    let conn = rig
        .instance
        .step_admit(
            connection_id,
            authority,
            server,
            vfs,
            Box::new(MockFactotum),
            0,
            NOW_UNIX,
        )
        .expect("admit");
    (client, conn, binding)
}

#[derive(Debug)]
struct Reply {
    typ: u8,
    handle: [u8; 8],
    msg: Msg,
    lease_gen: u64,
    granted_mode: u8,
    resume_selector: Option<[u8; 32]>,
}

#[allow(clippy::too_many_arguments)]
fn rpc(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts,
    message: &Msg,
    now_ms: u64,
) -> Reply {
    let lane = match typ {
        wire::TSYNC | wire::TCOMPOUND | wire::TACK | wire::RACK => MeshLane::Metadata,
        wire::TSTREAM => MeshLane::BulkPage,
        _ => MeshLane::Control,
    };
    let mut packet = client
        .seal_lane(lane, typ, tag, handle, exts, &body(message), now_ms)
        .expect("client seals");
    let replies = rig
        .instance
        .step_packet(connection_id, &mut packet, now_ms)
        .expect("server handles");
    let mut reply = replies.into_iter().next().expect("server replies");
    let reply_typ = reply.get(4).copied();
    let reply_lane = if matches!(reply_typ, Some(wire::RSYNC | wire::RCOMPOUND)) {
        MeshLane::Metadata
    } else if reply_typ == Some(wire::RSTREAM)
        || (lane == MeshLane::BulkPage && reply_typ == Some(wire::RERROR))
    {
        MeshLane::BulkPage
    } else {
        MeshLane::Control
    };
    let verified = client
        .open_lane(reply_lane, Unverified::new(&mut reply, 8192).expect("reply frames"), now_ms, true)
        .expect("client opens reply");
    let rtyp = verified.header().typ;
    let rhandle = verified.header().fid_handle;
    let (lease_gen, granted_mode, resume_selector) = if verified.header().ext_mask != 0 {
        let parsed =
            tlv::parse(verified.header().ext_mask, verified.tlvs()).expect("reply TLVs parse");
        let (lgen, gmode) = parsed
            .qid_volatility
            .map(|q| (q.lease_gen, q.granted_mode))
            .unwrap_or((0, 0));
        (lgen, gmode, parsed.resume_selector.copied())
    } else {
        (0, 0, None)
    };
    let rmsg = msg::decode_body(rtyp, verified.body()).expect("reply decodes");
    Reply {
        typ: rtyp,
        handle: rhandle,
        msg: rmsg,
        lease_gen,
        granted_mode,
        resume_selector,
    }
}

fn attach(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    token: [u8; 32],
    tag: u16,
) -> Reply {
    let cap = Exts { cap_token: Some(&token), ..Exts::default() };
    rpc(
        rig,
        connection_id,
        client,
        wire::TATTACH,
        tag,
        [0u8; 8],
        &cap,
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"alice".to_vec(), aname: Vec::new() },
        0,
    )
}

fn walk(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    tag: u16,
    fid: u32,
    handle: [u8; 8],
    newfid: u32,
    names: &[&[u8]],
) -> Reply {
    rpc(
        rig,
        connection_id,
        client,
        wire::TWALK,
        tag,
        handle,
        &Exts::default(),
        &Msg::Twalk { fid, newfid, wname: names.iter().map(|n| n.to_vec()).collect() },
        0,
    )
}

fn open_fid(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    tag: u16,
    fid: u32,
    handle: [u8; 8],
    mode: u8,
) -> Reply {
    rpc(
        rig,
        connection_id,
        client,
        wire::TOPEN,
        tag,
        handle,
        &Exts::default(),
        &Msg::Topen { fid, mode },
        0,
    )
}

fn assert_error(reply: &Reply, want: &[u8]) {
    match &reply.msg {
        Msg::Rerror { ename } => assert_eq!(ename, want),
        other => panic!("expected Rerror({:?}), got {other:?}", String::from_utf8_lossy(want)),
    }
}


fn simple_vfs_with_files(names: &[(&[u8], &[u8])]) -> Box<dyn ExportVfs> {
    let mut vfs = SimpleVfs::new();
    for (name, data) in names {
        let qid = vfs.add_file(name, data);
        vfs.set_volatility(qid.path, VolatilityClass::Leased);
    }
    Box::new(vfs)
}

fn leased_simple_vfs() -> Box<dyn ExportVfs> {
    simple_vfs_with_files(&[
        (b"file", b"initial-content"),
        (b"bps", b"bps"),
        (b"iops", b"iops"),
        (b"fids", b"fids"),
        (b"tree", b"tree"),
    ])
}

fn attach_walk(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    token: [u8; 32],
) -> [u8; 8] {
    let a = attach(rig, connection_id, client, token, 1);
    assert!(matches!(a.msg, Msg::Rattach { .. }), "attach failed: {:?}", a.msg);
    a.handle
}

// ---------------------------------------------------------------------------
// Multi-client listener, credentials, VFS isolation
// ---------------------------------------------------------------------------

#[test]
fn smoke_fixture_certified_attach_and_read() {
    let _serial = serial();
    let rig = Rig::new(31, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept slot");
    let token = [0x11; 32];
    let (mut client, conn, _, _) =
        admit(&rig, conn, &CredentialSpec::direct(1001), token);
    let root_h = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root_h, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }), "walk failed: {:?}", w.msg);
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, OREAD as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }), "open failed: {:?}", o.msg);
    let r = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREAD,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 64 },
        0,
    );
    match r.msg {
        Msg::Rread { data } => assert_eq!(data, b"initial-content"),
        other => panic!("expected Rread, got {other:?}"),
    }
}

#[test]
fn interleaved_clients_keep_independent_credentials_and_vfs() {
    let _serial = serial();
    let rig = Rig::new(41, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let (_, _, vfs_a) = rig.independent_vfs();
    let (_, _, vfs_b) = rig.independent_vfs();
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0x41; 32];
    let token_b = [0x42; 32];
    let spec_a = CredentialSpec::direct(2001).with_peer(0x51);
    let spec_b = CredentialSpec::direct(2002).with_peer(0x52);
    let (mut client_a, conn_a, bind_a) =
        admit_with_vfs(&rig, conn_a, &spec_a, token_a, 0, vfs_a);
    let (mut client_b, conn_b, bind_b) =
        admit_with_vfs(&rig, conn_b, &spec_b, token_b, 0, vfs_b);
    assert_ne!(bind_a.peer, bind_b.peer);
    assert_ne!(bind_a.leaf.serial, bind_b.leaf.serial);
    assert_eq!(bind_a.user, bind_b.user);

    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);

    // Interleave writes; each connection keeps its own credential and VFS.
    let wa = walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"file"]);
    assert!(matches!(wa.msg, Msg::Rwalk { .. }), "walk A failed: {:?}", wa.msg);
    let oa = open_fid(&rig, conn_a, &mut client_a, 3, 2, wa.handle, ORDWR as u8);
    assert!(matches!(oa.msg, Msg::Ropen { .. }), "open A failed: {:?}", oa.msg);
    let wb = walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"file"]);
    assert!(matches!(wb.msg, Msg::Rwalk { .. }), "walk B failed: {:?}", wb.msg);
    let ob = open_fid(&rig, conn_b, &mut client_b, 3, 2, wb.handle, ORDWR as u8);
    assert!(matches!(ob.msg, Msg::Ropen { .. }), "open B failed: {:?}", ob.msg);

    let write_a = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TWRITE,
        4,
        oa.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"AAAA".to_vec() },
        0,
    );
    assert!(matches!(write_a.msg, Msg::Rwrite { count: 4 }), "write A: {:?}", write_a.msg);
    let write_b = rpc(
        &rig,
        conn_b,
        &mut client_b,
        wire::TWRITE,
        4,
        ob.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"BBBBBB".to_vec() },
        0,
    );
    assert!(matches!(write_b.msg, Msg::Rwrite { count: 6 }), "write B: {:?}", write_b.msg);

    for (mut client, conn, handle, expected) in [
        (&mut client_a, conn_a, oa.handle, b"AAAA".as_slice()),
        (&mut client_b, conn_b, ob.handle, b"BBBBBB".as_slice()),
    ] {
        let r = rpc(
            &rig,
            conn,
            &mut client,
            wire::TREAD,
            5,
            handle,
            &Exts::default(),
            &Msg::Tread { fid: 2, offset: 0, count: expected.len() as u32 },
            0,
        );
        match r.msg {
            Msg::Rread { data } => assert_eq!(data, expected),
            other => panic!("expected isolated content, got {other:?}"),
        }
    }
}

#[test]
fn same_peer_independent_mounts_never_adopt_fids() {
    let _serial = serial();
    let rig = Rig::new(42, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let (_, _, vfs_a) = rig.independent_vfs();
    let (_, _, vfs_b) = rig.independent_vfs();
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0x43; 32];
    let token_b = [0x44; 32];
    let spec = CredentialSpec::direct(2101).with_peer(0x61);
    let (mut client_a, conn_a, bind_a) =
        admit_with_vfs(&rig, conn_a, &spec, token_a, 0, vfs_a);
    let (mut client_b, conn_b, bind_b) =
        admit_with_vfs(&rig, conn_b, &spec, token_b, 0, vfs_b);
    assert_eq!(bind_a.peer, bind_b.peer, "same peer identity");
    assert_eq!(bind_a.leaf, bind_b.leaf);
    assert_eq!(rig.instance.active_count(), 2);
    let mut ids = rig.instance.active_connection_ids();
    ids.sort_unstable();
    assert_eq!(ids, vec![conn_a, conn_b]);

    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let wa = walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"file"]);
    assert!(matches!(wa.msg, Msg::Rwalk { .. }));
    let oa = open_fid(&rig, conn_a, &mut client_a, 3, 2, wa.handle, ORDWR as u8);
    assert!(matches!(oa.msg, Msg::Ropen { .. }));
    let wr = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TWRITE,
        4,
        oa.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"only-A".to_vec() },
        0,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 6 }));

    // B has no fid 2 yet: it must not inherit A's fid or data.
    let stolen = rpc(
        &rig,
        conn_b,
        &mut client_b,
        wire::TREAD,
        2,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 16 },
        0,
    );
    assert!(matches!(stolen.msg, Msg::Rerror { .. }), "B must not read A's fid: {:?}", stolen.msg);

    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    let wb = walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"file"]);
    assert!(matches!(wb.msg, Msg::Rwalk { .. }));
    let ob = open_fid(&rig, conn_b, &mut client_b, 3, 2, wb.handle, OREAD as u8);
    assert!(matches!(ob.msg, Msg::Ropen { .. }));
    let r = rpc(
        &rig,
        conn_b,
        &mut client_b,
        wire::TREAD,
        4,
        ob.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 32 },
        0,
    );
    match r.msg {
        Msg::Rread { data } => assert_eq!(data, b"initial-content", "B mount has its own backend"),
        other => panic!("expected B own file, got {other:?}"),
    }
}

#[test]
fn listener_admits_32_clients_and_backpressures_33rd() {
    let _serial = serial();
    let rig = Rig::new(43, &PolicyConfig::base(WIDE_UID), ExportMode::ReadOnly);
    let mut conns = Vec::new();
    for i in 0..32u32 {
        let conn = rig.instance.begin_accept().expect("accept within cap");
        let token = [0x50u8.wrapping_add(i as u8); 32];
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"file", b"x");
        let (mut client, conn, _) = admit_with_vfs(
            &rig,
            conn,
            &CredentialSpec::direct(2200 + u64::from(i)).with_peer(0x70),
            token,
            0,
            Box::new(vfs),
        );
        let root = attach_walk(&rig, conn, &mut client, token);
        assert!(matches!(
            walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]).msg,
            Msg::Rwalk { .. }
        ));
        conns.push(conn);
    }
    assert_eq!(rig.instance.active_count(), 32);
    assert_eq!(rig.instance.accepted_count(), 32);
    assert_eq!(rig.instance.begin_accept().err(), Some("mesh: export listener busy"));
    assert_eq!(rig.instance.active_count(), 32);
    assert_eq!(rig.instance.accepted_count(), 32, "backpressured accept is not counted");

    let detached = rig.instance.step_detach(conns[0], 0).expect("detach one slot");
    assert_eq!(rig.instance.active_count(), 31);
    assert_eq!(rig.instance.detached_count(), 1);
    let replacement = rig.instance.begin_accept().expect("freed slot admits next");
    assert_eq!(rig.instance.accepted_count(), 33);
    assert!(rig.instance.begin_accept().is_err(), "still at cap");
    rig.instance.abort_accept(replacement);
    let _ = detached;
    rig.instance.shutdown("mesh: test cleanup", 0);
}

// ---------------------------------------------------------------------------
// Successor publication / Reloading / demotion / lease downgrade
// ---------------------------------------------------------------------------

fn check_quota_policy(base: u64, burst: u32, iops: u32, fids: u16, hard: bool) -> QuotaPolicy {
    let profile = QuotaProfile {
        sustained_bps: base,
        burst_bytes: burst,
        max_iops: iops,
        max_stateful_fids: fids,
        qos_class: 1,
        flags: if hard { 2 } else { 0 },
    };
    QuotaPolicy {
        profiles: vec![QuotaProfile::unlimited(), QuotaProfile::default_anon(), profile],
        bindings: vec![r9_rbac::QuotaBinding {
            kind: r9_rbac::QuotaBindingKind::PrincipalOverride,
            scope_present: false,
            scope_id: 0,
            provider_slot: 0,
            role_id: 0,
            principal_uid: WIDE_UID,
            quota_id: r9_rbac::QuotaProfileId(2),
        }],
    }
}

#[test]
fn successor_acl_and_quota_update_demotes_open_fids() {
    let _serial = serial();
    let mut rig = Rig::new(51, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x55; 32];
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(3001),
        token,
        0,
        leased_simple_vfs(),
    );
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }), "open: {:?}", o.msg);
    assert_eq!(o.granted_mode, LEASE_MODE_WRITE);
    assert!(o.lease_gen > 0);
    let wr = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"before".to_vec() },
        0,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 6 }));
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn, 2).map(|entry| entry.object))
        .expect("indexed file fid");
    let lease_object = object.to_lease_object();
    let old_gen = rig
        .hub
        .as_ref()
        .unwrap()
        .table()
        .record_object(lease_object)
        .expect("write lease record")
        .lease_gen();
    assert_eq!(rig.hub.as_ref().unwrap().table().record_object(lease_object).unwrap().state(), port::lease::LeaseState::Exclusive);

    // Successor: remove WRITE from every scope and switch the principal to a
    // different quota profile (read/stat/lease-read remain, so the handle is
    // demoted rather than closed).
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.seq = 2;
    cfg.rules = (0..cfg.scopes.len() as u16)
        .map(|scope| (scope, 1, PermMask::WALK | PermMask::READ | PermMask::STAT | PermMask::LEASE_READ, PermMask::EMPTY))
        .collect();
    cfg.quota = check_quota_policy(10_000_000, 1_000_000, 1000, 16, false);
    let bundle = make_bundle(&rig.authority, &cfg);
    let staged = rig
        .instance
        .publication()
        .stage_successor_artifacts(
            &bundle.receipt,
            &bundle.users,
            &bundle.signature,
            &bundle.policy,
            &bundle.crl,
            NOW_UNIX,
        )
        .expect("stage ACL/quota successor");
    let instance = Arc::clone(&rig.instance);
    let installer = std::thread::spawn(move || instance.step_install_staged(staged, NOW_UNIX, 0));
    let hub = Arc::clone(rig.hub.as_ref().unwrap());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(record) = hub.table().record_object(lease_object) {
            if record.state() == port::lease::LeaseState::Revoking {
                break;
            }
        }
        assert!(std::time::Instant::now() < deadline, "downgrade never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        hub.validate_revoke_ack_object(lease_object, conn, old_gen, LEASE_ACK_ACCEPTED)
            .expect("downgrade ack"),
        "single writer ack completes the downgrade"
    );
    let outcome = installer.join().expect("installer thread").expect("successor install");
    assert!(outcome.installed);
    assert_eq!(outcome.generation, 2);
    assert!(outcome.closed_sessions.is_empty(), "demotion keeps the open handle");
    assert!(outcome.fenced.is_empty());
    rig.bundle = bundle;
    let record = hub.table().record_object(lease_object).expect("surviving lease");
    assert_eq!(record.state(), port::lease::LeaseState::Shared);
    assert_eq!(record.target_mode(), LEASE_MODE_READ);
    assert!(record.lease_gen() > old_gen, "acknowledged downgrade bumps generation");

    // Open fid: reads still work, writes are demoted.
    let rd = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREAD,
        5,
        o.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 6 },
        0,
    );
    assert!(matches!(rd.msg, Msg::Rread { .. }), "read after demotion: {:?}", rd.msg);
    let denied = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        6,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"after".to_vec() },
        0,
    );
    assert_error(&denied, b"permission denied");
    let snap = rig
        .quota
        .snapshot(&rig.identity(), &ds::gcra::ClassFeedbackScales::nominal(), 0)
        .expect("quota snapshot");
    assert_eq!(snap.quota_id, Some(r9_rbac::QuotaProfileId(2)));
    let indexed = rig
        .instance
        .with_index(|idx| idx.get(conn, 2).cloned())
        .expect("indexed open fid");
    assert!(!indexed.effective_perms.contains(PermMask::WRITE));
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn successor_membership_or_effective_set_change_closes_session() {
    let _serial = serial();
    for case in 0..2u8 {
        let mut rig = Rig::new(52 + case, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
        let conn_a = rig.instance.begin_accept().expect("accept A");
        let conn_b = rig.instance.begin_accept().expect("accept B");
        let (mut client_a, conn_a, _, _) =
            admit(&rig, conn_a, &CredentialSpec::direct(3101).with_peer(0x71), [0x56; 32]);
        let (mut client_b, conn_b, _, _) =
            admit(&rig, conn_b, &CredentialSpec::direct(3102).with_peer(0x72), [0x57; 32]);
        let _ = attach_walk(&rig, conn_a, &mut client_a, [0x56; 32]);
        let _ = attach_walk(&rig, conn_b, &mut client_b, [0x57; 32]);
        let mut cfg = PolicyConfig::base(WIDE_UID);
        cfg.seq = 2;
        if case == 0 {
            // Effective membership set shrinks from [import,extra] to [import].
            cfg.projected_groups = set(&[GROUP_IMPORT]);
        } else {
            // The principal mapping disappears from the successor membership table.
            cfg.include_principal = false;
        }
        let outcome = rig.install_successor(&cfg, 0).expect("successor install");
        assert!(outcome.installed);
        let mut closed = outcome.closed_sessions;
        closed.sort_unstable();
        assert_eq!(closed, vec![conn_a, conn_b], "case {case} closes both sessions");
        assert_eq!(rig.instance.active_count(), 0);
        assert!(rig.instance.step_packet(conn_a, &mut [], 0).is_err());
        assert!(rig.fatal().is_none());
    }
}

impl Rig {
    fn fatal(&self) -> Option<&'static str> {
        self.instance.fatal_reason()
    }
}

#[test]
fn successor_leaf_parent_uid_revocation_closes_affected_sessions() {
    let _serial = serial();
    let mut rig = Rig::new(54, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn1 = rig.instance.begin_accept().expect("accept leaf");
    let conn2 = rig.instance.begin_accept().expect("accept parent");
    let conn3 = rig.instance.begin_accept().expect("accept unaffected");
    let (mut c1, conn1, _, _) =
        admit(&rig, conn1, &CredentialSpec::direct(4001).with_peer(0x81), [0x61; 32]);
    let (mut c2, conn2, _, _) = admit(
        &rig,
        conn2,
        &CredentialSpec::delegated(4102, 4101).with_peer(0x82),
        [0x62; 32],
    );
    let (mut c3, conn3, _, _) =
        admit(&rig, conn3, &CredentialSpec::direct(4003).with_peer(0x83), [0x63; 32]);
    for (client, conn, token) in [
        (&mut c1, conn1, [0x61; 32]),
        (&mut c2, conn2, [0x62; 32]),
        (&mut c3, conn3, [0x63; 32]),
    ] {
        let root = attach_walk(&rig, conn, client, token);
        let w = walk(&rig, conn, client, 2, 1, root, 2, &[b"file"]);
        assert!(matches!(w.msg, Msg::Rwalk { .. }), "walk before revocation: {:?}", w.msg);
    }

    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.crl_seq = 2;
    cfg.revoked_serials = vec![(rig.authority.root.key.issuer_id, vec![4001])];
    let out = rig.install_successor(&cfg, 0).expect("leaf revocation successor");
    assert_eq!(out.closed_sessions, vec![conn1], "only the revoked leaf closes");
    assert_eq!(rig.instance.active_count(), 2);
    let rd = rpc(
        &rig,
        conn3,
        &mut c3,
        wire::TSTAT,
        3,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tstat { fid: 2 },
        0,
    );
    assert!(matches!(rd.msg, Msg::Rstat { .. }), "unaffected session stays live: {:?}", rd.msg);

    cfg.crl_seq = 3;
    cfg.revoked_serials = vec![
        (rig.authority.root.key.issuer_id, vec![4001, 4101]),
    ];
    let out = rig.install_successor(&cfg, 0).expect("parent revocation successor");
    assert_eq!(out.closed_sessions, vec![conn2], "delegated parent revocation closes");
    assert_eq!(rig.instance.active_count(), 1);

    cfg.crl_seq = 4;
    cfg.revoked_uids = vec![WIDE_UID];
    let out = rig.install_successor(&cfg, 0).expect("uid revocation successor");
    assert_eq!(out.closed_sessions, vec![conn3], "UID revocation closes remaining");
    assert_eq!(rig.instance.active_count(), 0);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn successor_rollback_stale_missing_mixed_publication_fails_closed() {
    let _serial = serial();
    let cases = ["rollback", "stale", "missing", "missing_artifacts", "mixed", "clock"];
    for (index, case) in cases.iter().enumerate() {
        let _ = index;
        let mut rig = Rig::new(60, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
        if *case == "rollback" {
            // Start from seq 2 then present a lower seq receipt.
            let mut initial = PolicyConfig::base(WIDE_UID);
            initial.crl_seq = 3;
            let initial_bundle = make_bundle(&rig.authority, &initial);
            let publication = initial_bundle.publication(&rig.authority, 1, NOW_UNIX);
            rig.instance = ExportInstance::from_components(
                export_config(&rig.authority, ExportMode::ReadWrite, TelemetryMode::None),
                empty_blueprint(),
                publication,
                Arc::clone(&rig.quota),
                rig.hub.as_ref().map(|h| Arc::clone(h) as Arc<dyn LeaseBroker>),
            )
            .expect("replacement instance");
            rig.bundle = initial_bundle;
        }
        let conn = rig.instance.begin_accept().expect("accept");
        let token = [0x64; 32];
        let (mut client, conn, _, _) =
            admit(&rig, conn, &CredentialSpec::direct(4201), token);
        let root = attach_walk(&rig, conn, &mut client, token);
        assert!(matches!(walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]).msg, Msg::Rwalk { .. }));

        let mut cfg = PolicyConfig::base(WIDE_UID);
        cfg.seq = 2;
        if *case == "rollback" {
            cfg.crl_seq = 2;
        } else if *case == "stale" {
            cfg.crl_seq = 2;
        } else if *case == "mixed" || *case == "missing" || *case == "missing_artifacts" || *case == "clock" {
            cfg.crl_seq = 2;
        }
        let bundle = make_bundle(&rig.authority, &cfg);
        let prev = &rig.bundle;
        let result = match *case {
            "rollback" => rig.instance.publication().stage_successor_artifacts(
                &bundle.receipt,
                &bundle.users,
                &bundle.signature,
                &bundle.policy,
                &bundle.crl,
                NOW_UNIX,
            ),
            "stale" => rig.instance.publication().stage_successor_artifacts(
                &bundle.receipt,
                &bundle.users,
                &bundle.signature,
                &bundle.policy,
                &bundle.crl,
                NOW_UNIX + 3 * 86_400,
            ),
            "missing" => rig.instance.publication().stage_successor_artifacts(
                &bundle.receipt[..12],
                &bundle.users,
                &bundle.signature,
                &bundle.policy,
                &bundle.crl,
                NOW_UNIX,
            ),
            "missing_artifacts" => rig.instance.publication().stage_successor_artifacts(
                &bundle.receipt,
                &[],
                &[],
                &[],
                &[],
                NOW_UNIX,
            ),
            "mixed" => rig.instance.publication().stage_successor_artifacts(
                &bundle.receipt,
                &prev.users,
                &prev.signature,
                &prev.policy,
                &bundle.crl,
                NOW_UNIX,
            ),
            "clock" => rig.instance.publication().stage_successor_artifacts(
                &bundle.receipt,
                &bundle.users,
                &bundle.signature,
                &bundle.policy,
                &bundle.crl,
                NOW_UNIX.saturating_sub(1),
            ),
            _ => unreachable!(),
        };
        assert!(result.is_err(), "case {case} must reject");
        assert!(
            rig.instance.publication().fatal_reason().is_some(),
            "case {case} marks publication fatal"
        );
        assert!(rig.instance.step_successor(NOW_UNIX, 0).is_err(), "case {case} fatal poll");
        assert_eq!(rig.instance.active_count(), 0, "case {case} closes every active session");
        assert!(rig.instance.fatal_reason().is_some());
    }
}

#[test]
fn policy_sequence_above_u32_supported() {
    let _serial = serial();
    let huge = (1u64 << 32) + 7;
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.seq = huge;
    let mut rig = Rig::with_components(
        TestAuthority::new(64),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x65; 32];
    let (mut client, conn, _, _) = admit(&rig, conn, &CredentialSpec::direct(4301), token);
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));

    let mut next = cfg.clone();
    next.seq = huge + 5;
    let outcome = rig.install_successor(&next, 0).expect("wide successor install");
    assert!(outcome.installed);
    assert_eq!(outcome.closed_sessions, Vec::<u32>::new());
    {
        let node = LockNode::new();
        let policy = rig.instance.publication().policy_handle();
        let guard = policy.lock(&node);
        assert_eq!(guard.header.policy_seq, huge + 5);
    }
    let snap = rig
        .quota
        .snapshot(&rig.identity(), &ds::gcra::ClassFeedbackScales::nominal(), 0)
        .expect("quota snapshot after wide seq");
    assert_eq!(snap.open_fids, 1);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn crl_or_quota_only_successor_preserves_lease_generation() {
    let _serial = serial();
    let mut rig = Rig::new(65, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x66; 32];
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(4401),
        token,
        0,
        leased_simple_vfs(),
    );
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, OWRITE as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    assert_eq!(o.granted_mode, LEASE_MODE_WRITE);
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn, 2).map(|e| e.object))
        .unwrap()
        .to_lease_object();
    let generation = rig.hub.as_ref().unwrap().table().record_object(object).unwrap().lease_gen();

    // CRL-only successor: pair bytes stay identical, CRL sequence advances.
    let mut crl_cfg = PolicyConfig::base(WIDE_UID);
    crl_cfg.crl_seq = 2;
    let out = rig.install_successor(&crl_cfg, 0).expect("crl-only successor");
    assert!(out.closed_sessions.is_empty());
    let rec = rig.hub.as_ref().unwrap().table().record_object(object).unwrap();
    assert_eq!(rec.lease_gen(), generation, "CRL-only successor preserves lease generation");
    assert_eq!(rec.state(), port::lease::LeaseState::Exclusive);

    // Quota-only successor: policy sequence advances, permissions unchanged.
    let mut quota_cfg = crl_cfg.clone();
    quota_cfg.seq = 2;
    quota_cfg.quota = check_quota_policy(20_000_000, 2_000_000, 2000, 32, false);
    let out = rig.install_successor(&quota_cfg, 0).expect("quota-only successor");
    assert!(out.closed_sessions.is_empty());
    let rec = rig.hub.as_ref().unwrap().table().record_object(object).unwrap();
    assert_eq!(rec.lease_gen(), generation, "quota-only successor preserves lease generation");
    assert_eq!(rec.state(), port::lease::LeaseState::Exclusive);
    let wr = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"still-writable".to_vec() },
        0,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 14 }), "write after quota-only: {:?}", wr.msg);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn successor_write_removal_acknowledges_downgrade_or_fences_offender() {
    let _serial = serial();
    let mut rig = Rig::new(66, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0x67; 32];
    let token_b = [0x68; 32];
    let (mut client_a, conn_a, _) = admit_with_vfs(
        &rig,
        conn_a,
        &CredentialSpec::direct(4501).with_peer(0x91),
        token_a,
        0,
        leased_simple_vfs(),
    );
    let (mut client_b, conn_b, _) = admit_with_vfs(
        &rig,
        conn_b,
        &CredentialSpec::direct(4502).with_peer(0x92),
        token_b,
        0,
        leased_simple_vfs(),
    );
    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let wa = walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"file"]);
    assert!(matches!(wa.msg, Msg::Rwalk { .. }));
    let oa = open_fid(&rig, conn_a, &mut client_a, 3, 2, wa.handle, OWRITE as u8);
    assert!(matches!(oa.msg, Msg::Ropen { .. }));
    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    let wb = walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"file"]);
    assert!(matches!(wb.msg, Msg::Rwalk { .. }));
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn_a, 2).map(|e| e.object))
        .unwrap()
        .to_lease_object();

    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.seq = 2;
    cfg.rules = (0..cfg.scopes.len() as u16)
        .map(|scope| {
            (
                scope,
                1,
                PermMask::WALK | PermMask::READ | PermMask::STAT | PermMask::LEASE_READ,
                PermMask::EMPTY,
            )
        })
        .collect();
    let staged = rig.stage_successor(&cfg, NOW_UNIX).expect("stage write removal");
    let instance = Arc::clone(&rig.instance);
    let installer = std::thread::spawn(move || instance.step_install_staged(staged, NOW_UNIX, 0));
    let hub = Arc::clone(rig.hub.as_ref().unwrap());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if hub
            .table()
            .record_object(object)
            .is_some_and(|r| r.state() == port::lease::LeaseState::Revoking)
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "downgrade wait never armed");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Advance the monotonic export clock past the bounded 5 s acknowledgement
    // window; the silent writer alone is fenced and closed.
    set_ticks(port::lease::LEASE_ACK_TIMEOUT_MS + 1);
    let outcome = installer.join().expect("installer").expect("successor install");
    assert!(outcome.installed);
    assert!(outcome.fenced.contains(&conn_a), "offender fenced: {:?}", outcome.fenced);
    assert_eq!(outcome.closed_sessions, vec![conn_a]);
    assert!(rig.instance.active_connection_ids().contains(&conn_b));
    assert!(hub.table().record_object(object).is_none_or(|r| r.reader_count() <= 1));
    rig.bundle = make_bundle(&rig.authority, &cfg);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn stateless_epoch_and_stale_generation_fence_fail() {
    let _serial = serial();
    let rig = Rig::new(67, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x69; 32];
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(4601),
        token,
        FEAT_BURST_FENCED_WRITES,
        leased_simple_vfs(),
    );
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, OWRITE as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    assert_eq!(o.granted_mode, LEASE_MODE_WRITE);
    let generation = o.lease_gen;
    assert!(generation > 0);
    let stale = rpc(
        &rig,
        conn,
        &mut client,
        wire::TSYNC,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: generation.saturating_sub(1) },
        0,
    );
    assert_error(&stale, b"stale");
    let ok = rpc(
        &rig,
        conn,
        &mut client,
        wire::TSYNC,
        5,
        o.handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: generation },
        0,
    );
    assert_eq!(ok.typ, wire::RSYNC, "current generation sync succeeds: {:?}", ok.msg);

    let old_policy = {
        let node = LockNode::new();
        rig.instance.publication().policy_handle().lock(&node).clone()
    };
    assert!(r9_rbac::stateless_cap_epoch_current(&old_policy, rig.authority.domain, 0, 1));
    assert!(!r9_rbac::stateless_cap_epoch_current(&old_policy, rig.authority.domain, 0, 7));
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.seq = 2;
    cfg.scopes[0].2 = 7;
    let staged = rig
        .instance
        .publication()
        .stage_successor_artifacts(
            &make_bundle(&rig.authority, &cfg).receipt,
            &make_bundle(&rig.authority, &cfg).users,
            &make_bundle(&rig.authority, &cfg).signature,
            &make_bundle(&rig.authority, &cfg).policy,
            &make_bundle(&rig.authority, &cfg).crl,
            NOW_UNIX,
        )
        .expect("stage epoch successor");
    let out = rig.instance.step_install_staged(staged, NOW_UNIX, 0).expect("epoch install");
    assert!(out.closed_sessions.is_empty(), "epoch change keeps handles");
    {
        let node = LockNode::new();
        let new_policy = rig.instance.publication().policy_handle();
        let guard = new_policy.lock(&node);
        assert!(!r9_rbac::stateless_cap_epoch_current(&guard, rig.authority.domain, 0, 1));
        assert!(r9_rbac::stateless_cap_epoch_current(&guard, rig.authority.domain, 0, 7));
    }
    rig.instance.shutdown("mesh: test cleanup", 0);
}

// ---------------------------------------------------------------------------
// Detached-session rebind, fencing and expiry
// ---------------------------------------------------------------------------

fn stream_rpc(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    tag: u16,
    handle: [u8; 8],
    stream_id: u32,
    flags: u16,
    offset: u64,
    count: u32,
    data: Vec<u8>,
    now_ms: u64,
) -> Reply {
    rpc(
        rig,
        connection_id,
        client,
        wire::TSTREAM,
        tag,
        handle,
        &Exts::default(),
        &Msg::Tstream { fid_handle: handle, stream_id, flags, offset, count, data },
        now_ms,
    )
}

fn fresh_adoption_parts(
    rig: &Rig,
    connection_id: u32,
    spec: &CredentialSpec,
    token: [u8; 32],
) -> (
    ExportSession,
    Session,
    Arc<port::mesh::certified::Authority>,
) {
    let (server, client, authority, _, _) =
        build_server_session(rig, connection_id, spec, token, 0);
    (server, client, authority)
}

fn stats_row_present(conv: u32) -> bool {
    let reg = MeshStatsRegistration::new(conv, [0; 16], OwnerKind::Anonymous, 0, None);
    match register_stats_connection(reg) {
        Ok(()) => {
            let _ = unregister_stats_connection(conv);
            false
        }
        Err(_) => true,
    }
}

#[test]
fn rebind_adopts_unique_detached_session_with_open_writable_fids_and_streams() {
    let _serial = serial();
    let rig = Rig::new(70, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn1 = rig.instance.begin_accept().expect("accept original");
    let token1 = [0x70; 32];
    let spec = CredentialSpec::direct(5001).with_peer(0xa1);
    let vfs = simple_vfs_with_files(&[(b"file", b"abcdefghij")]);
    let (mut client1, conn1, _) = admit_with_vfs(&rig, conn1, &spec, token1, 0, vfs);
    let a1 = attach(&rig, conn1, &mut client1, token1, 1);
    assert!(matches!(a1.msg, Msg::Rattach { .. }), "attach: {:?}", a1.msg);
    let selector = a1.resume_selector.expect("server Rattach carries resume selector");
    assert_ne!(selector, [0u8; 32]);
    assert_ne!(selector, token1, "selector is distinct from the capability token");
    let w = walk(&rig, conn1, &mut client1, 2, 1, a1.handle, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn1, &mut client1, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }), "open: {:?}", o.msg);
    assert_eq!(o.granted_mode, LEASE_MODE_WRITE);
    let wr = rpc(
        &rig,
        conn1,
        &mut client1,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"abcd".to_vec() },
        0,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 4 }));
    let wrest = stream_rpc(
        &rig,
        conn1,
        &mut client1,
        5,
        o.handle,
        2,
        port::chan::msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
        0,
    );
    assert!(matches!(wrest.msg, Msg::Rstream { .. }), "stream open: {:?}", wrest.msg);
    let wdata = stream_rpc(
        &rig,
        conn1,
        &mut client1,
        6,
        o.handle,
        2,
        port::chan::msg::STREAM_DATA,
        0,
        4,
        b"WXYZ".to_vec(),
        0,
    );
    assert!(matches!(wdata.msg, Msg::Rstream { .. }), "stream write: {:?}", wdata.msg);
    let rread = stream_rpc(
        &rig,
        conn1,
        &mut client1,
        7,
        o.handle,
        1,
        port::chan::msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        0,
    );
    assert!(matches!(rread.msg, Msg::Rstream { .. }));
    let rfirst = stream_rpc(
        &rig,
        conn1,
        &mut client1,
        8,
        o.handle,
        1,
        port::chan::msg::STREAM_DATA,
        0,
        2,
        Vec::new(),
        0,
    );
    match rfirst.msg {
        Msg::Rstream { data, .. } => assert_eq!(data, b"WX"),
        other => panic!("read stream: {other:?}"),
    }
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn1, 2).map(|e| e.object))
        .expect("indexed fid")
        .to_lease_object();
    let lease_gen = rig.hub.as_ref().unwrap().table().record_object(object).unwrap().lease_gen();

    let detached = rig.instance.step_detach(conn1, 1_000).expect("detach");
    assert_eq!(detached.as_bytes(), &selector);
    assert_eq!(rig.instance.active_count(), 0);
    assert_eq!(rig.instance.detached_count(), 1);
    let mut old_packet = client1
        .seal(
            wire::TREAD,
            9,
            o.handle,
            &Exts::default(),
            &body(&Msg::Tread { fid: 2, offset: 0, count: 2 }),
            0,
        )
        .expect("old writer seals");
    assert!(
        rig.instance.step_packet(conn1, &mut old_packet, 0).is_err(),
        "detached old connection is fenced"
    );

    let conn2 = rig.instance.begin_accept().expect("accept fresh");
    let token2 = [0x71; 32];
    let (mut client2, conn2, _) = admit_with_vfs(
        &rig,
        conn2,
        &spec,
        token2,
        0,
        Box::new(SimpleVfs::new()),
    );
    let adopt_exts = Exts {
        cap_token: Some(&token2),
        resume_selector: Some(&selector),
        ..Exts::default()
    };
    let a2 = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TATTACH,
        1,
        [0u8; 8],
        &adopt_exts,
        &Msg::Tattach {
            fid: 1,
            afid: u32::MAX,
            uname: b"alice".to_vec(),
            aname: Vec::new(),
        },
        1_001,
    );
    assert!(matches!(a2.msg, Msg::Rattach { .. }), "resume attach: {:?}", a2.msg);
    let rotated = a2.resume_selector.expect("rotated selector on adoption Rattach");
    assert_ne!(rotated, selector, "selector rotates on adoption");
    assert_ne!(rotated, token2);
    assert_ne!(rotated, [0u8; 32]);
    assert_eq!(rig.instance.active_count(), 1);
    assert_eq!(rig.instance.detached_count(), 0);
    assert_eq!(rig.instance.active_connection_ids(), vec![conn2]);
    assert!(rig.instance.step_packet(conn1, &mut old_packet, 0).is_err());

    // Surviving open fid and streams keep their state.
    let still = rpc_stat(&rig, conn2, &mut client2, o.handle, 2);
    assert!(matches!(still.msg, Msg::Rstat { .. }), "adopted fid stat: {:?}", still.msg);
    let rnext = stream_rpc(
        &rig,
        conn2,
        &mut client2,
        10,
        o.handle,
        1,
        port::chan::msg::STREAM_DATA,
        2,
        4,
        Vec::new(),
        1_001,
    );
    match rnext.msg {
        Msg::Rstream { data, .. } => assert_eq!(data, b"YZef"),
        other => panic!("resumed stream read: {other:?}"),
    }
    let wnext = stream_rpc(
        &rig,
        conn2,
        &mut client2,
        11,
        o.handle,
        2,
        port::chan::msg::STREAM_DATA,
        4,
        2,
        b"++".to_vec(),
        1_001,
    );
    assert!(matches!(wnext.msg, Msg::Rstream { .. }), "resumed stream write: {:?}", wnext.msg);
    let direct = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TWRITE,
        12,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 6, data: b"!!".to_vec() },
        1_001,
    );
    assert!(matches!(direct.msg, Msg::Rwrite { count: 2 }));
    let record = rig.hub.as_ref().unwrap().table().record_object(object).expect("lease survives");
    assert_eq!(record.lease_gen(), lease_gen);
    assert_eq!(record.state(), port::lease::LeaseState::Exclusive);
    rig.instance.shutdown("mesh: test cleanup", 2_000);
}

fn rpc_stat(rig: &Rig, conn: u32, client: &mut Session, handle: [u8; 8], fid: u32) -> Reply {
    rpc(
        rig,
        conn,
        client,
        wire::TSTAT,
        20,
        handle,
        &Exts::default(),
        &Msg::Tstat { fid },
        1_001,
    )
}

#[test]
fn rebind_fences_old_writer_before_new_effect_and_preserves_debt_leases() {
    let _serial = serial();
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.quota = check_quota_policy(100_000, 1_000_000, 1000, 16, false);
    let rig = Rig::with_components(
        TestAuthority::new(71),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let conn1 = rig.instance.begin_accept().expect("accept");
    let token1 = [0x72; 32];
    let spec = CredentialSpec::direct(5101).with_peer(0xa2);
    let (mut client1, conn1, _) =
        admit_with_vfs(&rig, conn1, &spec, token1, 0, leased_simple_vfs());
    let a1 = attach(&rig, conn1, &mut client1, token1, 1);
    let selector = a1.resume_selector.expect("selector");
    let w = walk(&rig, conn1, &mut client1, 2, 1, a1.handle, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn1, &mut client1, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    let wr = rpc(
        &rig,
        conn1,
        &mut client1,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'd'; 1000] },
        0,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 1000 }));
    let identity = rig.identity();
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let before = rig.quota.snapshot(&identity, &scales, 0).expect("debt slot");
    assert!(before.byte_tat_ns > 0);
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn1, 2).map(|e| e.object))
        .expect("indexed fid")
        .to_lease_object();
    let lease_gen = rig.hub.as_ref().unwrap().table().record_object(object).unwrap().lease_gen();

    let detached = rig.instance.step_detach(conn1, 100).expect("detach");
    assert_eq!(detached.as_bytes(), &selector);
    let mut old_write = client1
        .seal(
            wire::TWRITE,
            5,
            o.handle,
            &Exts::default(),
            &body(&Msg::Twrite { fid: 2, offset: 0, data: b"stale-writer".to_vec() }),
            0,
        )
        .expect("old writer seals");
    assert!(rig.instance.step_packet(conn1, &mut old_write, 0).is_err());
    let after_detach = rig.quota.snapshot(&identity, &scales, 0).expect("debt slot");
    assert_eq!(after_detach.byte_tat_ns, before.byte_tat_ns, "fenced writer has no effect");
    let rec = rig.hub.as_ref().unwrap().table().record_object(object).expect("lease");
    assert_eq!(rec.lease_gen(), lease_gen);

    let conn2 = rig.instance.begin_accept().expect("accept fresh");
    let token2 = [0x73; 32];
    let (mut client2, conn2, _) =
        admit_with_vfs(&rig, conn2, &spec, token2, 0, Box::new(SimpleVfs::new()));
    let exts = Exts {
        cap_token: Some(&token2),
        resume_selector: Some(detached.as_bytes()),
        ..Exts::default()
    };
    let a2 = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TATTACH,
        1,
        [0u8; 8],
        &exts,
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"alice".to_vec(), aname: Vec::new() },
        101,
    );
    assert!(matches!(a2.msg, Msg::Rattach { .. }), "adopt: {:?}", a2.msg);
    let after_adopt = rig.quota.snapshot(&identity, &scales, 0).expect("debt slot");
    assert_eq!(after_adopt.byte_tat_ns, before.byte_tat_ns, "rebind preserves debt");
    assert_eq!(after_adopt.open_fids, before.open_fids, "rebind preserves open fids");
    let rec = rig.hub.as_ref().unwrap().table().record_object(object).expect("lease");
    assert_eq!(rec.lease_gen(), lease_gen, "rebind preserves lease generation");
    assert_eq!(rec.state(), port::lease::LeaseState::Exclusive);

    let wr2 = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TWRITE,
        2,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'e'; 100] },
        101,
    );
    assert!(matches!(wr2.msg, Msg::Rwrite { count: 100 }), "new writer works: {:?}", wr2.msg);
    let after_effect = rig.quota.snapshot(&identity, &scales, 101).expect("debt slot");
    assert!(
        after_effect.byte_tat_ns >= after_adopt.byte_tat_ns,
        "debt is not reset on rebind"
    );
    rig.instance.shutdown("mesh: test cleanup", 200);
}

#[test]
fn rebind_rejects_active_ambiguous_wrong_export_identity_peer_expired_selector() {
    let _serial = serial();
    let rig = Rig::new(72, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x74; 32];
    let spec = CredentialSpec::delegated(5102, 5101).with_peer(0xa3);
    let (mut client, conn, binding) =
        admit_with_vfs(&rig, conn, &spec, token, 0, Box::new(SimpleVfs::new()));
    let a = attach(&rig, conn, &mut client, token, 1);
    let selector = a.resume_selector.expect("active selector");

    // Active selector is rejected via the real resume-attach path.
    let active = rpc(
        &rig,
        conn,
        &mut client,
        wire::TATTACH,
        2,
        [0u8; 8],
        &Exts {
            cap_token: Some(&token),
            resume_selector: Some(&selector),
            ..Exts::default()
        },
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"alice".to_vec(), aname: Vec::new() },
        0,
    );
    assert_error(&active, b"mesh: session already active");

    let detached = rig.instance.step_detach(conn, 1_000).expect("detach");
    assert_eq!(detached.as_bytes(), &selector);

    // Wrong identity: same mapped user/peer but effective set differs.
    let wrong_identity = CredentialSpec {
        granted: set(&[GROUP_IMPORT]),
        ..spec.clone()
    };
    let (server, _client, authority) = fresh_adoption_parts(&rig, 9001, &wrong_identity, [0x75; 32]);
    assert_eq!(
        rig.instance
            .step_adopt(detached.as_bytes(), server, authority, Box::new(MockFactotum), 1_001)
            .err(),
        Some(SelectorRejection::WrongIdentity)
    );
    // Wrong leaf reference.
    let wrong_leaf = CredentialSpec::delegated(5199, 5101).with_peer(0xa3);
    let (server, _client, authority) = fresh_adoption_parts(&rig, 9002, &wrong_leaf, [0x76; 32]);
    assert_eq!(
        rig.instance
            .step_adopt(detached.as_bytes(), server, authority, Box::new(MockFactotum), 1_001)
            .err(),
        Some(SelectorRejection::WrongLeaf)
    );
    // Wrong parent reference.
    let wrong_parent = CredentialSpec::delegated(5102, 5199).with_peer(0xa3);
    let (server, _client, authority) = fresh_adoption_parts(&rig, 9003, &wrong_parent, [0x77; 32]);
    assert_eq!(
        rig.instance
            .step_adopt(detached.as_bytes(), server, authority, Box::new(MockFactotum), 1_001)
            .err(),
        Some(SelectorRejection::WrongParent)
    );
    // Wrong peer node.
    let wrong_peer = CredentialSpec::delegated(5102, 5101).with_peer(0xa4);
    let (server, _client, authority) = fresh_adoption_parts(&rig, 9004, &wrong_peer, [0x78; 32]);
    assert_eq!(
        rig.instance
            .step_adopt(detached.as_bytes(), server, authority, Box::new(MockFactotum), 1_001)
            .err(),
        Some(SelectorRejection::WrongPeer)
    );
    // Unknown / stale selector.
    let (server, _client, authority) =
        fresh_adoption_parts(&rig, 9005, &spec, [0x79; 32]);
    assert_eq!(
        rig.instance
            .step_adopt(&[0xaa; 32], server, authority, Box::new(MockFactotum), 1_001)
            .err(),
        Some(SelectorRejection::Unknown)
    );

    // Wrong export and ambiguous-selector rules in the production registry.
    let mut registry: DetachedRegistry<()> = DetachedRegistry::with_limits(2, DETACHED_TTL_MS);
    let cap = [0x99; 32];
    registry
        .detach(ResumeSelector::from_bytes([0x55; 32]), 7, 1, binding.clone(), cap, 0, ())
        .expect("detach fixture");
    assert_eq!(
        registry
            .take_for_adoption(&[0x55; 32], 8, &binding, 0)
            .err(),
        Some(SelectorRejection::WrongExport)
    );
    assert_eq!(
        registry
            .detach(ResumeSelector::from_bytes([0x55; 32]), 7, 2, binding.clone(), cap, 0, ())
            .err(),
        Some(SelectorRejection::Ambiguous)
    );
    let active_sel = ResumeSelector::from_bytes([0x66; 32]);
    registry.mark_active(active_sel).expect("mark active");
    assert_eq!(
        registry
            .detach(active_sel, 7, 3, binding.clone(), cap, 0, ())
            .err(),
        Some(SelectorRejection::Ambiguous)
    );

    // Expired selector via a real fresh connection resume attach: rejected
    // and the expired detached entry is cleaned up.
    let conn2 = rig.instance.begin_accept().expect("accept fresh");
    let token2 = [0x7a; 32];
    let (mut client2, conn2, _) = admit_with_vfs(
        &rig,
        conn2,
        &spec,
        token2,
        0,
        Box::new(SimpleVfs::new()),
    );
    let expired_now = 1_000 + DETACHED_TTL_MS;
    let expired = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TATTACH,
        1,
        [0u8; 8],
        &Exts {
            cap_token: Some(&token2),
            resume_selector: Some(&detached.as_bytes()),
            ..Exts::default()
        },
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"alice".to_vec(), aname: Vec::new() },
        expired_now,
    );
    assert_error(&expired, b"mesh: resume session expired");
    assert_eq!(rig.instance.detached_count(), 0);
    assert!(!stats_row_present(987_654_321));
    rig.instance.shutdown("mesh: test cleanup", expired_now);
}

#[test]
fn detached_expiry_clunks_fids_and_releases_resources() {
    let _serial = serial();
    let rig = Rig::with_components(
        TestAuthority::new(73),
        &PolicyConfig::base(WIDE_UID),
        ExportMode::ReadWrite,
        TelemetryMode::Mesh,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x7b; 32];
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(5201).with_peer(0xa5),
        token,
        0,
        leased_simple_vfs(),
    );
    let identity = rig.identity();
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let a = attach(&rig, conn, &mut client, token, 1);
    let selector = a.resume_selector.expect("selector");
    let w = walk(&rig, conn, &mut client, 2, 1, a.handle, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, OWRITE as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn, 2).map(|e| e.object))
        .expect("indexed fid")
        .to_lease_object();
    assert!(rig.hub.as_ref().unwrap().table().record_object(object).is_some());
    assert_eq!(rig.quota.snapshot(&identity, &scales, 0).expect("slot").open_fids, 1);
    assert!(stats_row_present(conn), "telemetry row registered while active");

    let detached = rig.instance.step_detach(conn, 1_000).expect("detach");
    assert_eq!(detached.as_bytes(), &selector);
    assert_eq!(rig.instance.detached_count(), 1);
    assert!(stats_row_present(conn), "detached session keeps its row until expiry");
    assert!(!rig.instance.with_index(|idx| idx.entries_for_connection(conn).is_empty()));
    let expired_now = 1_000 + DETACHED_TTL_MS;
    assert_eq!(rig.instance.step_expire_detached(expired_now), 1);
    assert_eq!(rig.instance.detached_count(), 0);
    assert_eq!(rig.quota.snapshot(&identity, &scales, expired_now).expect("slot").open_fids, 0);
    assert!(
        rig.hub.as_ref().unwrap().table().record_object(object).is_none(),
        "expiry releases the detached lease"
    );
    assert!(!stats_row_present(conn), "expiry unregisters telemetry row");
    assert!(rig.instance.with_index(|idx| idx.entries_for_connection(conn).is_empty()));
    let (server, _client, authority) =
        fresh_adoption_parts(&rig, 9006, &CredentialSpec::direct(5201).with_peer(0xa5), [0x7c; 32]);
    assert_eq!(
        rig.instance
            .step_adopt(detached.as_bytes(), server, authority, Box::new(MockFactotum), expired_now)
            .err(),
        Some(SelectorRejection::Unknown)
    );
    rig.instance.shutdown("mesh: test cleanup", expired_now);
}

#[test]
fn live_swap_reclaim_remains_rejected() {
    let _serial = serial();
    let rig = Rig::new(74, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x7d; 32];
    let (mut client, conn, _, _) = admit(&rig, conn, &CredentialSpec::direct(5301), token);
    let a = attach(&rig, conn, &mut client, token, 1);
    assert!(matches!(a.msg, Msg::Rattach { .. }));
    let mut body_bytes = vec![0u8; 12];
    body_bytes[..8].copy_from_slice(&port::migration_wire::R9_TRECLAIM_MAGIC);
    body_bytes[10..12]
        .copy_from_slice(&port::migration_wire::RECLAIM_FLAG_LIVE_SWAP.to_le_bytes());
    let mut packet = client
        .seal(wire::TRECLAIM, 2, [0u8; 8], &Exts::default(), &body_bytes, 0)
        .expect("seal live swap");
    assert!(
        rig.instance.step_packet(conn, &mut packet, 0).is_err(),
        "LIVE_SWAP is rejected on a certified export"
    );
    // Ordinary session remains usable after the rejected reclaim.
    let w = walk(&rig, conn, &mut client, 3, 1, a.handle, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    rig.instance.shutdown("mesh: test cleanup", 0);
}

// ---------------------------------------------------------------------------
// Shared lease conflicts and revocation
// ---------------------------------------------------------------------------

#[test]
fn two_clients_shared_exclusive_lease_conflicts_and_revocation() {
    let _serial = serial();
    let rig = Rig::new(80, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0x80; 32];
    let token_b = [0x81; 32];
    let (mut client_a, conn_a, _) = admit_with_vfs(
        &rig,
        conn_a,
        &CredentialSpec::direct(6001).with_peer(0xb1),
        token_a,
        0,
        leased_simple_vfs(),
    );
    let (mut client_b, conn_b, _) = admit_with_vfs(
        &rig,
        conn_b,
        &CredentialSpec::direct(6002).with_peer(0xb2),
        token_b,
        0,
        leased_simple_vfs(),
    );
    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    let wa = walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"file"]);
    assert!(matches!(wa.msg, Msg::Rwalk { .. }));
    let wb = walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"file"]);
    assert!(matches!(wb.msg, Msg::Rwalk { .. }));
    let oa = open_fid(&rig, conn_a, &mut client_a, 3, 2, wa.handle, OREAD as u8);
    assert!(matches!(oa.msg, Msg::Ropen { .. }));
    assert_eq!(oa.granted_mode, LEASE_MODE_READ);
    let ob = open_fid(&rig, conn_b, &mut client_b, 3, 2, wb.handle, OREAD as u8);
    assert!(matches!(ob.msg, Msg::Ropen { .. }));
    assert_eq!(ob.granted_mode, LEASE_MODE_READ);
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn_a, 2).map(|e| e.object))
        .expect("A indexed file");
    let lease_object = object.to_lease_object();
    let hub = Arc::clone(rig.hub.as_ref().unwrap());
    let rec = hub.table().record_object(lease_object).expect("shared lease");
    assert_eq!(rec.state(), port::lease::LeaseState::Shared);
    assert_eq!(rec.reader_count(), 2, "both clients share the read lease");

    // B requests an exclusive write open: A's read lease must be revoked and
    // acknowledged before B proceeds.
    let wb3 = walk(&rig, conn_b, &mut client_b, 4, 1, root_b, 3, &[b"file"]);
    assert!(matches!(wb3.msg, Msg::Rwalk { .. }));
    let old_gen = rec.lease_gen();
    let rig_ref = &rig;
    let (mut client_b, reply_b) = std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let mut cb = client_b;
            let reply = rpc(
                rig_ref,
                conn_b,
                &mut cb,
                wire::TOPEN,
                5,
                wb3.handle,
                &Exts::default(),
                &Msg::Topen { fid: 3, mode: OWRITE as u8 },
                0,
            );
            (cb, reply)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if hub
                .table()
                .record_object(lease_object)
                .is_some_and(|r| r.state() == port::lease::LeaseState::Revoking)
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "read revocation never armed");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            hub.validate_revoke_ack_object(lease_object, conn_a, old_gen, LEASE_ACK_ACCEPTED)
                .expect("reader revoke ack"),
            "sole reader ack grants the writer"
        );
        handle.join().expect("open thread")
    });
    assert!(matches!(reply_b.msg, Msg::Ropen { .. }), "write open: {:?}", reply_b.msg);
    assert_eq!(reply_b.granted_mode, LEASE_MODE_WRITE);
    let rec = hub.table().record_object(lease_object).expect("exclusive lease");
    assert_eq!(rec.state(), port::lease::LeaseState::Exclusive);
    assert!(rec.lease_gen() > old_gen, "writer grant bumps generation");

    // A read request conflicts with B's exclusive lease; B never acknowledges
    // and is fenced at the bounded deadline while A receives the read lease.
    let wa4 = walk(&rig, conn_a, &mut client_a, 4, 1, root_a, 4, &[b"file"]);
    assert!(matches!(wa4.msg, Msg::Rwalk { .. }));
    let rig_ref = &rig;
    let (mut client_a, reply_a) = std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let mut ca = client_a;
            let reply = rpc(
                rig_ref,
                conn_a,
                &mut ca,
                wire::TOPEN,
                5,
                wa4.handle,
                &Exts::default(),
                &Msg::Topen { fid: 4, mode: OREAD as u8 },
                0,
            );
            (ca, reply)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if hub
                .table()
                .record_object(lease_object)
                .is_some_and(|r| r.state() == port::lease::LeaseState::Revoking)
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "write downgrade never armed");
            std::thread::sleep(Duration::from_millis(1));
        }
        set_ticks(port::lease::LEASE_ACK_TIMEOUT_MS + 1);
        handle.join().expect("read open thread")
    });
    assert!(matches!(reply_a.msg, Msg::Ropen { .. }), "read open after fence: {:?}", reply_a.msg);
    assert!(hub.is_client_fenced(conn_b), "silent writer alone is fenced");
    assert!(!hub.is_client_fenced(conn_a));
    let fenced = rpc(
        &rig,
        conn_b,
        &mut client_b,
        wire::TSTAT,
        6,
        wb.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 2 },
        0,
    );
    assert_error(&fenced, b"client fenced");
    let ok = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TREAD,
        7,
        oa.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 8 },
        0,
    );
    assert!(matches!(ok.msg, Msg::Rread { .. }), "other client remains usable: {:?}", ok.msg);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn ordinary_read_write_rechecks_live_lease_without_feature_negotiation() {
    let _serial = serial();
    let rig = Rig::new(81, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0x82; 32];
    let token_b = [0x83; 32];
    let (mut client_a, conn_a, _) = admit_with_vfs(
        &rig,
        conn_a,
        &CredentialSpec::direct(6101).with_peer(0xc1),
        token_a,
        0,
        leased_simple_vfs(),
    );
    let (mut client_b, conn_b, _) = admit_with_vfs(
        &rig,
        conn_b,
        &CredentialSpec::direct(6102).with_peer(0xc2),
        token_b,
        0,
        leased_simple_vfs(),
    );
    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let wa = walk(&rig, conn_a, &mut client_a, 3, 1, root_a, 2, &[b"file"]);
    assert!(matches!(wa.msg, Msg::Rwalk { .. }));
    let oa = open_fid(&rig, conn_a, &mut client_a, 4, 2, wa.handle, ORDWR as u8);
    assert!(matches!(oa.msg, Msg::Ropen { .. }));
    assert_eq!(oa.granted_mode, LEASE_MODE_WRITE);
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn_a, 2).map(|entry| entry.object))
        .expect("indexed file fid")
        .to_lease_object();
    let hub = Arc::clone(rig.hub.as_ref().unwrap());
    // The writer's ordinary write succeeds before any conflicting request.
    let first = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TWRITE,
        5,
        oa.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"ok".to_vec() },
        0,
    );
    assert!(matches!(first.msg, Msg::Rwrite { count: 2 }), "initial write: {:?}", first.msg);

    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    let wb = walk(&rig, conn_b, &mut client_b, 3, 1, root_b, 2, &[b"file"]);
    assert!(matches!(wb.msg, Msg::Rwalk { .. }));
    let rig_ref = &rig;
    let (mut client_b, reply_b) = std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let mut cb = client_b;
            let reply = rpc(
                rig_ref,
                conn_b,
                &mut cb,
                wire::TOPEN,
                4,
                wb.handle,
                &Exts::default(),
                &Msg::Topen { fid: 2, mode: OWRITE as u8 },
                0,
            );
            (cb, reply)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if hub
                .table()
                .record_object(object)
                .is_some_and(|r| r.state() == port::lease::LeaseState::Revoking)
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "revocation never armed");
            std::thread::sleep(Duration::from_millis(1));
        }
        // While the conflict is unresolved, the old writer's ordinary write
        // is refused server-side even though no fence extension was sent.
        let blocked = rpc(
            rig_ref,
            conn_a,
            &mut client_a,
            wire::TWRITE,
            6,
            oa.handle,
            &Exts::default(),
            &Msg::Twrite { fid: 2, offset: 0, data: b"no".to_vec() },
            0,
        );
        assert_error(&blocked, b"permission denied");
        set_ticks(port::lease::LEASE_ACK_TIMEOUT_MS + 1);
        handle.join().expect("open thread")
    });
    assert!(matches!(reply_b.msg, Msg::Ropen { .. }), "new writer granted: {:?}", reply_b.msg);
    assert_eq!(reply_b.granted_mode, LEASE_MODE_WRITE);
    assert!(hub.is_client_fenced(conn_a), "silent old writer fenced");
    let fenced = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TWRITE,
        7,
        oa.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"x".to_vec() },
        0,
    );
    assert_error(&fenced, b"client fenced");
    let post = rpc(
        &rig,
        conn_b,
        &mut client_b,
        wire::TWRITE,
        8,
        reply_b.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"new".to_vec() },
        0,
    );
    assert!(matches!(post.msg, Msg::Rwrite { count: 3 }), "new writer works: {:?}", post.msg);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

// ---------------------------------------------------------------------------
// Domain-scoped quota aggregation and debt
// ---------------------------------------------------------------------------

fn quota_scopes_cfg() -> PolicyConfig {
    let mut cfg = PolicyConfig::base(WIDE_UID);
    let bps = QuotaProfile {
        sustained_bps: 1_000,
        burst_bytes: 100,
        max_iops: u32::MAX,
        max_stateful_fids: u16::MAX,
        qos_class: 1,
        flags: 2,
    };
    let iops = QuotaProfile {
        sustained_bps: u64::MAX,
        burst_bytes: u32::MAX,
        max_iops: 1,
        max_stateful_fids: u16::MAX,
        qos_class: 1,
        flags: 2,
    };
    let fids = QuotaProfile {
        sustained_bps: u64::MAX,
        burst_bytes: u32::MAX,
        max_iops: u32::MAX,
        max_stateful_fids: 1,
        qos_class: 1,
        flags: 0,
    };
    let bindings = vec![
        r9_rbac::QuotaBinding {
            kind: r9_rbac::QuotaBindingKind::PrincipalOverride,
            scope_present: true,
            scope_id: 3,
            provider_slot: 0,
            role_id: 0,
            principal_uid: WIDE_UID,
            quota_id: r9_rbac::QuotaProfileId(2),
        },
        r9_rbac::QuotaBinding {
            kind: r9_rbac::QuotaBindingKind::PrincipalOverride,
            scope_present: true,
            scope_id: 4,
            provider_slot: 0,
            role_id: 0,
            principal_uid: WIDE_UID,
            quota_id: r9_rbac::QuotaProfileId(3),
        },
        r9_rbac::QuotaBinding {
            kind: r9_rbac::QuotaBindingKind::PrincipalOverride,
            scope_present: true,
            scope_id: 5,
            provider_slot: 0,
            role_id: 0,
            principal_uid: WIDE_UID,
            quota_id: r9_rbac::QuotaProfileId(4),
        },
    ];
    cfg.quota = QuotaPolicy {
        profiles: vec![
            QuotaProfile::unlimited(),
            QuotaProfile::default_anon(),
            bps,
            iops,
            fids,
        ],
        bindings,
    };
    cfg
}

fn admit_file_client(
    rig: &Rig,
    spec: &CredentialSpec,
    token: [u8; 32],
    path: &[u8],
    mode: u8,
) -> (Session, u32, [u8; 8], u32, Reply) {
    let conn = rig.instance.begin_accept().expect("accept");
    let (mut client, conn, _) = admit_with_vfs(rig, conn, spec, token, 0, leased_simple_vfs());
    let root = attach_walk(rig, conn, &mut client, token);
    let w = walk(rig, conn, &mut client, 2, 1, root, 2, &[path]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }), "walk {path:?}: {:?}", w.msg);
    let o = open_fid(rig, conn, &mut client, 3, 2, w.handle, mode);
    assert!(matches!(o.msg, Msg::Ropen { .. }), "open {path:?}: {:?}", o.msg);
    (client, conn, o.handle, 2, o)
}

#[test]
fn two_clients_and_two_exports_share_domain_aggregate_bps_iops_fid_meters() {
    let _serial = serial();
    let authority = TestAuthority::new(90);
    let cfg = quota_scopes_cfg();
    let key = ServingAuthorityKey::from_pin(&authority.root);
    let quota = try_registry_table_for_key(key).expect("domain registry table");
    let rig_a = Rig::with_components(
        authority.clone(),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&quota),
        Some(new_hub()),
    );
    let rig_b = Rig::with_components(
        authority.clone(),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&quota),
        Some(new_hub()),
    );
    assert!(Arc::ptr_eq(&rig_a.quota, &rig_b.quota));
    assert!(Arc::ptr_eq(&rig_a.instance.quota_table(), &rig_b.instance.quota_table()));
    let identity = rig_a.identity();

    // Aggregate BPS: 60 bytes via export A and 60 via export B exceed the
    // shared 100-byte burst at hard reject.
    let (mut ca, conn_a, oa, _, _) = admit_file_client(
        &rig_a,
        &CredentialSpec::direct(6101).with_peer(0xc1),
        [0x90; 32],
        b"bps",
        ORDWR as u8,
    );
    let (mut cb, conn_b, ob, _, _) = admit_file_client(
        &rig_b,
        &CredentialSpec::direct(6102).with_peer(0xc2),
        [0x91; 32],
        b"bps",
        ORDWR as u8,
    );
    let w1 = rpc(
        &rig_a,
        conn_a,
        &mut ca,
        wire::TWRITE,
        4,
        oa,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'x'; 60] },
        0,
    );
    assert!(matches!(w1.msg, Msg::Rwrite { count: 60 }), "first aggregate write: {:?}", w1.msg);
    let w2 = rpc(
        &rig_b,
        conn_b,
        &mut cb,
        wire::TWRITE,
        4,
        ob,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'y'; 60] },
        0,
    );
    assert_error(&w2, b"rate limit exceeded");
    let snap = rig_a
        .quota
        .snapshot(&identity, &ds::gcra::ClassFeedbackScales::nominal(), 0)
        .expect("aggregate BPS slot");
    assert_eq!(snap.byte_tat_ns, 60_000_000);

    // Aggregate IOPS: metadata requests on /bps (same identity slot) also use
    // the same owner slot, but we use a fresh authority/table for clean IOPS.
    let authority2 = TestAuthority::new(91);
    let key2 = ServingAuthorityKey::from_pin(&authority2.root);
    let quota2 = try_registry_table_for_key(key2).expect("domain registry IOPS");
    let rig_1 = Rig::with_components(
        authority2.clone(),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&quota2),
        Some(new_hub()),
    );
    let rig_2 = Rig::with_components(
        authority2.clone(),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&quota2),
        Some(new_hub()),
    );
    let (mut c1, conn1, o1, _, _) = admit_file_client(
        &rig_1,
        &CredentialSpec::direct(6201).with_peer(0xc3),
        [0x92; 32],
        b"iops",
        OREAD as u8,
    );
    let (mut c2, conn2, _o2, _, _) = admit_file_client(
        &rig_2,
        &CredentialSpec::direct(6202).with_peer(0xc4),
        [0x93; 32],
        b"iops",
        OREAD as u8,
    );
    // Two opens charged two of the eight metadata bursts; Tstat charges one
    // more metadata IOPS each until the shared slot rejects.
    let mut rejected = false;
    let mut requests = 2u32;
    'iops: for _ in 0..14 {
        let (rig, conn, client, handle) = if requests % 2 == 0 {
            (&rig_1, conn1, &mut c1, o1)
        } else {
            (&rig_2, conn2, &mut c2, _o2)
        };
        requests += 1;
        let r = rpc(
            rig,
            conn,
            client,
            wire::TSTAT,
            5,
            handle,
            &Exts::default(),
            &Msg::Tstat { fid: 2 },
            0,
        );
        match r.msg {
            Msg::Rstat { .. } => {}
            Msg::Rerror { ref ename } if ename == b"metadata iops quota exceeded" => {
                rejected = true;
                break 'iops;
            }
            other => panic!("unexpected IOPS reply {other:?}"),
        }
    }
    assert!(rejected, "aggregate metadata IOPS must reject across exports");
    assert_eq!(quota2.snapshot(&rig_1.identity(), &ds::gcra::ClassFeedbackScales::nominal(), 0).map(|s| s.open_fids), Some(2));

    // Aggregate FID ceiling: one stateful fid across both exports, second
    // open on the other export is rejected.
    let authority3 = TestAuthority::new(92);
    let key3 = ServingAuthorityKey::from_pin(&authority3.root);
    let quota3 = try_registry_table_for_key(key3).expect("domain registry FID");
    let rig_f1 = Rig::with_components(
        authority3.clone(),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&quota3),
        Some(new_hub()),
    );
    let rig_f2 = Rig::with_components(
        authority3.clone(),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&quota3),
        Some(new_hub()),
    );
    let (mut f1, fconn1, _, _, _) = admit_file_client(
        &rig_f1,
        &CredentialSpec::direct(6301).with_peer(0xc5),
        [0x94; 32],
        b"fids",
        OREAD as u8,
    );
    let _ = &mut f1;
    let fconn2 = rig_f2.instance.begin_accept().expect("accept F2");
    let (mut f2, fconn2, _) = admit_with_vfs(
        &rig_f2,
        fconn2,
        &CredentialSpec::direct(6302).with_peer(0xc6),
        [0x95; 32],
        0,
        leased_simple_vfs(),
    );
    let froot2 = attach_walk(&rig_f2, fconn2, &mut f2, [0x95; 32]);
    let fwalk = walk(&rig_f2, fconn2, &mut f2, 2, 1, froot2, 2, &[b"fids"]);
    assert!(matches!(fwalk.msg, Msg::Rwalk { .. }));
    let denied_fid = open_fid(&rig_f2, fconn2, &mut f2, 3, 2, fwalk.handle, OREAD as u8);
    assert_error(&denied_fid, b"rbac stateful fid quota exceeded");
    rig_a.instance.shutdown("mesh: test cleanup", 0);
    rig_b.instance.shutdown("mesh: test cleanup", 0);
    rig_1.instance.shutdown("mesh: test cleanup", 0);
    rig_2.instance.shutdown("mesh: test cleanup", 0);
    rig_f1.instance.shutdown("mesh: test cleanup", 0);
    rig_f2.instance.shutdown("mesh: test cleanup", 0);
    let _ = (conn_a, conn_b, conn1, conn2, fconn1);
}

#[test]
fn different_authority_tables_never_collide() {
    let _serial = serial();
    let cfg = quota_scopes_cfg();
    let a = TestAuthority::new(93);
    let b = TestAuthority::new(94);
    let key_a = ServingAuthorityKey::from_pin(&a.root);
    let key_b = ServingAuthorityKey::from_pin(&b.root);
    assert_ne!(key_a, key_b);
    let table_a = try_registry_table_for_key(key_a).expect("table A");
    let table_b = try_registry_table_for_key(key_b).expect("table B");
    assert!(!Arc::ptr_eq(&table_a, &table_b), "different authorities never share a table");
    let rig_a = Rig::with_components(
        a,
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&table_a),
        Some(new_hub()),
    );
    let rig_b = Rig::with_components(
        b,
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::clone(&table_b),
        Some(new_hub()),
    );
    let (mut ca, conn_a, oa, _, _) = admit_file_client(
        &rig_a,
        &CredentialSpec::direct(6401).with_peer(0xc7),
        [0x96; 32],
        b"bps",
        ORDWR as u8,
    );
    let (mut cb, conn_b, ob, _, _) = admit_file_client(
        &rig_b,
        &CredentialSpec::direct(6402).with_peer(0xc8),
        [0x97; 32],
        b"bps",
        ORDWR as u8,
    );
    for (rig, conn, client, handle, data) in [
        (&rig_a, conn_a, &mut ca, oa, b"a".repeat(80)),
        (&rig_b, conn_b, &mut cb, ob, b"b".repeat(80)),
    ] {
        let w = rpc(
            rig,
            conn,
            client,
            wire::TWRITE,
            4,
            handle,
            &Exts::default(),
            &Msg::Twrite { fid: 2, offset: 0, data },
            0,
        );
        assert!(matches!(w.msg, Msg::Rwrite { count: 80 }), "independent authority write: {:?}", w.msg);
    }
    rig_a.instance.shutdown("mesh: test cleanup", 0);
    rig_b.instance.shutdown("mesh: test cleanup", 0);
}

fn quota_file_profile(rate: u64, burst: u32, hard: bool) -> QuotaPolicy {
    QuotaPolicy {
        profiles: vec![
            QuotaProfile::unlimited(),
            QuotaProfile::default_anon(),
            QuotaProfile {
                sustained_bps: rate,
                burst_bytes: burst,
                max_iops: u32::MAX,
                max_stateful_fids: u16::MAX,
                qos_class: 1,
                flags: if hard { 2 } else { 0 },
            },
        ],
        bindings: vec![r9_rbac::QuotaBinding {
            kind: r9_rbac::QuotaBindingKind::PrincipalOverride,
            scope_present: true,
            scope_id: 6,
            provider_slot: 0,
            role_id: 0,
            principal_uid: WIDE_UID,
            quota_id: r9_rbac::QuotaProfileId(2),
        }],
    }
}

#[test]
fn quota_debt_rebases_on_successor_and_survives_rebind() {
    let _serial = serial();
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.quota = quota_file_profile(1_000, 1_000_000, false);
    let mut rig = Rig::with_components(
        TestAuthority::new(95),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let conn1 = rig.instance.begin_accept().expect("accept");
    let token1 = [0x98; 32];
    let spec = CredentialSpec::direct(6501).with_peer(0xd1);
    let (mut client1, conn1, _) =
        admit_with_vfs(&rig, conn1, &spec, token1, 0, leased_simple_vfs());
    let a1 = attach(&rig, conn1, &mut client1, token1, 1);
    let selector = a1.resume_selector.expect("selector");
    let w = walk(&rig, conn1, &mut client1, 2, 1, a1.handle, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn1, &mut client1, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    let w1 = rpc(
        &rig,
        conn1,
        &mut client1,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'q'; 1000] },
        0,
    );
    assert!(matches!(w1.msg, Msg::Rwrite { count: 1000 }));
    let identity = rig.identity();
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let debt = rig.quota.snapshot(&identity, &scales, 0).expect("debt slot");
    assert_eq!(debt.byte_tat_ns, 1_000_000_000);
    let object = rig
        .instance
        .with_index(|idx| idx.get(conn1, 2).map(|e| e.object))
        .unwrap()
        .to_lease_object();
    let lease_gen = rig.hub.as_ref().unwrap().table().record_object(object).unwrap().lease_gen();

    // Successor doubles the rate: debt rebases (halves in time), never resets.
    let mut cfg2 = cfg.clone();
    cfg2.seq = 2;
    cfg2.quota = quota_file_profile(2_000, 1_000_000, false);
    let out = rig.install_successor(&cfg2, 0).expect("quota successor");
    assert!(out.closed_sessions.is_empty());
    let w2 = rpc(
        &rig,
        conn1,
        &mut client1,
        wire::TWRITE,
        5,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 1000, data: vec![b'r'; 1] },
        0,
    );
    assert!(matches!(w2.msg, Msg::Rwrite { count: 1 }));
    let rebased = rig.quota.snapshot(&identity, &scales, 0).expect("rebased debt");
    assert_eq!(rebased.byte_tat_ns, 500_500_000, "debt rebases without resetting");

    // Detach and adopt: debt and lease generation survive on the same table.
    let detached = rig.instance.step_detach(conn1, 1_000).expect("detach");
    assert_eq!(detached.as_bytes(), &selector);
    let conn2 = rig.instance.begin_accept().expect("accept fresh");
    let token2 = [0x99; 32];
    let (mut client2, conn2, _) =
        admit_with_vfs(&rig, conn2, &spec, token2, 0, Box::new(SimpleVfs::new()));
    let a2 = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TATTACH,
        1,
        [0u8; 8],
        &Exts {
            cap_token: Some(&token2),
            resume_selector: Some(&selector),
            ..Exts::default()
        },
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"alice".to_vec(), aname: Vec::new() },
        1_001,
    );
    assert!(matches!(a2.msg, Msg::Rattach { .. }), "adopt: {:?}", a2.msg);
    let after_adopt = rig.quota.snapshot(&identity, &scales, 1_001).expect("adopt debt");
    assert_eq!(after_adopt.byte_tat_ns, 500_500_000, "rebind does not reset debt");
    assert_eq!(after_adopt.open_fids, 1);
    let rec = rig.hub.as_ref().unwrap().table().record_object(object).expect("lease");
    assert_eq!(rec.lease_gen(), lease_gen, "quota update/rebind preserves lease");
    let w3 = rpc(
        &rig,
        conn2,
        &mut client2,
        wire::TWRITE,
        2,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 1001, data: vec![b's'; 1] },
        2,
    );
    assert!(matches!(w3.msg, Msg::Rwrite { count: 1 }), "write after rebind: {:?}", w3.msg);
    let after_write = rig.quota.snapshot(&identity, &scales, 1_001).expect("write debt");
    assert_eq!(after_write.byte_tat_ns, 501_000_000);
    rig.instance.shutdown("mesh: test cleanup", 2_000);
}

#[allow(clippy::too_many_arguments)]
fn rpc_replies(
    rig: &Rig,
    connection_id: u32,
    client: &mut Session,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts,
    message: &Msg,
    now_ms: u64,
) -> Vec<Reply> {
    let lane = match typ {
        wire::TSYNC | wire::TCOMPOUND | wire::TACK | wire::RACK => MeshLane::Metadata,
        wire::TSTREAM => MeshLane::BulkPage,
        _ => MeshLane::Control,
    };
    let mut packet = client
        .seal_lane(lane, typ, tag, handle, exts, &body(message), now_ms)
        .expect("client seals");
    let replies = rig
        .instance
        .step_packet(connection_id, &mut packet, now_ms)
        .expect("server handles");
    let mut out = Vec::new();
    for mut reply in replies {
        let reply_typ = reply.get(4).copied();
        let reply_lane = if matches!(reply_typ, Some(wire::RSYNC | wire::RCOMPOUND)) {
            MeshLane::Metadata
        } else if reply_typ == Some(wire::RSTREAM)
            || (lane == MeshLane::BulkPage && reply_typ == Some(wire::RERROR))
        {
            MeshLane::BulkPage
        } else {
            MeshLane::Control
        };
        let verified = client
            .open_lane(
                reply_lane,
                Unverified::new(&mut reply, 8192).expect("reply frames"),
                now_ms,
                true,
            )
            .expect("client opens reply");
        let rtyp = verified.header().typ;
        let rhandle = verified.header().fid_handle;
        let (lease_gen, granted_mode, resume_selector) = if verified.header().ext_mask != 0 {
            let parsed =
                tlv::parse(verified.header().ext_mask, verified.tlvs()).expect("reply TLVs parse");
            let (lgen, gmode) = parsed
                .qid_volatility
                .map(|q| (q.lease_gen, q.granted_mode))
                .unwrap_or((0, 0));
            (lgen, gmode, parsed.resume_selector.copied())
        } else {
            (0, 0, None)
        };
        let rmsg = msg::decode_body(rtyp, verified.body()).expect("reply decodes");
        out.push(Reply {
            typ: rtyp,
            handle: rhandle,
            msg: rmsg,
            lease_gen,
            granted_mode,
            resume_selector,
        });
    }
    out
}

#[test]
fn deferred_pacing_cancel_commit_short_io_reconciles() {
    let _serial = serial();
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.quota = quota_file_profile(10_000_000, 100, false);
    let rig = Rig::with_components(
        TestAuthority::new(96),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x9a; 32];
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(6601).with_peer(0xd2),
        token,
        0,
        leased_simple_vfs(),
    );
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    let identity = rig.identity();
    let scales = ds::gcra::ClassFeedbackScales::nominal();
    let w1 = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'A'; 80] },
        0,
    );
    assert!(matches!(w1.msg, Msg::Rwrite { count: 80 }));
    assert_eq!(rig.quota.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns, 8_000);

    // Paced request is deferred with no immediate reply.
    let w2 = rpc_replies(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        5,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'B'; 80] },
        0,
    );
    assert!(w2.is_empty(), "paced request must not reply immediately");
    assert_eq!(rig.quota.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns, 16_000);
    // Flush cancels the deferred request and rolls its reservation back.
    let flush = rpc(
        &rig,
        conn,
        &mut client,
        wire::TFLUSH,
        6,
        o.handle,
        &Exts::default(),
        &Msg::Tflush { oldtag: 5 },
        0,
    );
    assert!(matches!(flush.msg, Msg::Rflush));
    assert_eq!(rig.quota.snapshot(&identity, &scales, 0).unwrap().byte_tat_ns, 8_000);
    let rd = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREAD,
        7,
        o.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 1 },
        1,
    );
    match rd.msg {
        Msg::Rread { data } => assert_eq!(data, b"A", "cancelled write had no backend effect"),
        other => panic!("expected read A: {other:?}"),
    }

    // A second paced request commits after its due time and replies exactly
    // once alongside the triggering operation.
    let w3 = rpc_replies(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        8,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'C'; 80] },
        0,
    );
    assert!(w3.is_empty());
    // now_ms=1 => now_ns=1_000_000 > due 6_000.
    let committed = rpc_replies(
        &rig,
        conn,
        &mut client,
        wire::TSTAT,
        9,
        o.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 2 },
        1,
    );
    assert!(
        committed.iter().any(|r| matches!(r.msg, Msg::Rwrite { count: 80 })),
        "deferred write committed: {:?}",
        committed.iter().map(|r| &r.msg).collect::<Vec<_>>()
    );
    assert!(committed.iter().any(|r| matches!(r.msg, Msg::Rstat { .. })));
    let rd2 = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREAD,
        10,
        o.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 1 },
        2,
    );
    match rd2.msg {
        Msg::Rread { data } => assert_eq!(data, b"C", "deferred write applied once"),
        other => panic!("expected read C: {other:?}"),
    }
    // Short read refunds the unused reserved bytes exactly once.
    let short_cfg = PolicyConfig {
        quota: quota_file_profile(10_000_000, 1000, false),
        ..PolicyConfig::base(WIDE_UID)
    };
    let short_rig = Rig::with_components(
        TestAuthority::new(97),
        &short_cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let sconn = short_rig.instance.begin_accept().expect("accept short");
    let stoken = [0x9b; 32];
    let (mut sclient, sconn, _) = admit_with_vfs(
        &short_rig,
        sconn,
        &CredentialSpec::direct(6701).with_peer(0xd3),
        stoken,
        0,
        simple_vfs_with_files(&[(b"file", b"0123456789")]),
    );
    let sroot = attach_walk(&short_rig, sconn, &mut sclient, stoken);
    let sw = walk(&short_rig, sconn, &mut sclient, 2, 1, sroot, 2, &[b"file"]);
    assert!(matches!(sw.msg, Msg::Rwalk { .. }));
    let so = open_fid(&short_rig, sconn, &mut sclient, 3, 2, sw.handle, OREAD as u8);
    assert!(matches!(so.msg, Msg::Ropen { .. }));
    let sr = rpc(
        &short_rig,
        sconn,
        &mut sclient,
        wire::TREAD,
        4,
        so.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 80 },
        0,
    );
    match sr.msg {
        Msg::Rread { data } => assert_eq!(data.len(), 10),
        other => panic!("expected short read: {other:?}"),
    }
    assert_eq!(
        short_rig.quota.snapshot(&short_rig.identity(), &scales, 0).unwrap().byte_tat_ns,
        1_000,
        "short read refunds to the actual 10-byte charge"
    );
    // Short write reconciliation via the real backend short-write fixture.
    let short_backend = MockBackend::new();
    short_backend.state().short_write = Some(32);
    let short_mnt = short_backend.mnt();
    let short_root = attach_fixture(&short_mnt, b"alice");
    let short_vfs = Box::new(ChanVfs::standalone(short_root, true).expect("short chan vfs"));
    let w_rig = short_rig;
    let wconn = w_rig.instance.begin_accept().expect("accept short write");
    let wtoken = [0x9c; 32];
    let (mut wclient, wconn, _) = admit_with_vfs(
        &w_rig,
        wconn,
        &CredentialSpec::direct(6702).with_peer(0xd4),
        wtoken,
        0,
        short_vfs,
    );
    let wroot = attach_walk(&w_rig, wconn, &mut wclient, wtoken);
    let ww = walk(&w_rig, wconn, &mut wclient, 2, 1, wroot, 2, &[b"file"]);
    assert!(matches!(ww.msg, Msg::Rwalk { .. }));
    let wo = open_fid(&w_rig, wconn, &mut wclient, 3, 2, ww.handle, OWRITE as u8);
    assert!(matches!(wo.msg, Msg::Ropen { .. }));
    // Both clients of this rig charge one principal's meter, and nothing has
    // moved the clock since the short read: its 1 µs is still owed when the
    // write is reserved, and the attach before it, on a scope no quota binds,
    // forgives none of it.
    let owed = w_rig.quota.snapshot(&w_rig.identity(), &scales, 0).unwrap().byte_tat_ns;
    assert_eq!(owed, 1_000, "the short read's charge outlives an unlimited scope's op");
    let wr = rpc(
        &w_rig,
        wconn,
        &mut wclient,
        wire::TWRITE,
        4,
        wo.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'z'; 80] },
        0,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 32 }), "short write: {:?}", wr.msg);
    assert_eq!(
        w_rig.quota.snapshot(&w_rig.identity(), &scales, 0).unwrap().byte_tat_ns - owed,
        3_200,
        "short write reconciles to the backend's 32 bytes"
    );
    rig.instance.shutdown("mesh: test cleanup", 0);
    w_rig.instance.shutdown("mesh: test cleanup", 0);
}

// ---------------------------------------------------------------------------
// Reloading linearization, listener faults, status rows, cross-connection rename
// ---------------------------------------------------------------------------

#[test]
fn admitted_mutation_linearizes_at_revocation_point() {
    let _serial = serial();
    let rig = Rig::with_components(
        TestAuthority::new(100),
        &PolicyConfig::base(WIDE_UID),
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        None,
    );
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0xa0; 32];
    let mut vfs = SimpleVfs::new();
    vfs.add_file(b"file", b"initial");
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(7001).with_peer(0xe1),
        token,
        0,
        Box::new(vfs),
    );
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }), "open: {:?}", o.msg);
    let admitted = rig.instance.admission_gate().try_admit().expect("admitted mutation guard");
    let pre = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"before".to_vec() },
        0,
    );
    assert!(matches!(pre.msg, Msg::Rwrite { count: 6 }));

    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.seq = 2;
    cfg.rules = (0..cfg.scopes.len() as u16)
        .map(|scope| {
            (
                scope,
                1,
                PermMask::WALK | PermMask::READ | PermMask::STAT | PermMask::LEASE_READ,
                PermMask::EMPTY,
            )
        })
        .collect();
    let staged = rig.stage_successor(&cfg, NOW_UNIX).expect("stage successor");
    let instance = Arc::clone(&rig.instance);
    let installer = std::thread::spawn(move || instance.step_install_staged(staged, NOW_UNIX, 0));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !rig.instance.admission_gate().is_reloading() {
        assert!(std::time::Instant::now() < deadline, "reloading gate never entered");
        std::thread::yield_now();
    }
    std::thread::sleep(Duration::from_millis(20));
    assert!(!installer.is_finished(), "installer drains admitted operations");
    assert_eq!(rig.instance.publication().generation(), 1, "policy not installed before drain");
    {
        let node = LockNode::new();
        let policy = rig.instance.publication().policy_handle();
        assert_eq!(policy.lock(&node).header.policy_seq, 1);
    }
    assert!(rig.instance.admission_gate().try_admit().is_none(), "new ops stopped while reloading");
    drop(admitted);
    let outcome = installer.join().expect("installer join").expect("successor install");
    assert!(outcome.installed);
    assert_eq!(outcome.generation, 2);
    assert_eq!(rig.instance.publication().generation(), 2);
    {
        let node = LockNode::new();
        let policy = rig.instance.publication().policy_handle();
        assert_eq!(policy.lock(&node).header.policy_seq, 2);
    }
    let rd = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREAD,
        5,
        o.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 6 },
        0,
    );
    match rd.msg {
        Msg::Rread { data } => assert_eq!(data, b"before", "admitted mutation survived the revocation point"),
        other => panic!("read after revoke: {other:?}"),
    }
    let denied = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        6,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"after".to_vec() },
        0,
    );
    assert_error(&denied, b"permission denied");
    rig.instance.shutdown("mesh: test cleanup", 0);
}

struct EofIo;

impl MntIo for EofIo {
    fn write_msg(&mut self, _buf: &[u8]) -> port::Result<u64> {
        Err("eof")
    }
    fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
        Ok(0)
    }
}

#[test]
fn one_bad_caller_does_not_stop_listener_and_fatal_closes_all() {
    let _serial = serial();
    let rig = Rig::new(101, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0xa1; 32];
    let token_b = [0xa2; 32];
    let (mut client_a, conn_a, _, _) =
        admit(&rig, conn_a, &CredentialSpec::direct(7101).with_peer(0xe2), token_a);
    let (mut client_b, conn_b, _, _) =
        admit(&rig, conn_b, &CredentialSpec::direct(7102).with_peer(0xe3), token_b);
    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    assert!(matches!(walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"file"]).msg, Msg::Rwalk { .. }));
    assert!(matches!(walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"file"]).msg, Msg::Rwalk { .. }));

    // One malformed caller fails its handshake without stopping the listener.
    let bad = rig.instance.begin_accept().expect("accept bad caller slot");
    assert!(rig
        .instance
        .accept_with_id(
            bad,
            Box::new(EofIo),
            Box::new(EofIo),
            Box::new(MockFactotum),
            NOW_UNIX,
        )
        .is_err());
    assert!(rig.instance.fatal_reason().is_none(), "bad caller is nonfatal");
    assert_eq!(rig.instance.active_count(), 2);
    assert_eq!(rig.instance.accepted_count(), 3);
    let check = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TREAD,
        3,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 4 },
        0,
    );
    assert_error(&check, b"mesh: file not open");
    // The listener still admits a good connection after the bad caller.
    let conn_c = rig.instance.begin_accept().expect("listener still accepting");
    let token_c = [0xa3; 32];
    let (mut client_c, conn_c, _, _) =
        admit(&rig, conn_c, &CredentialSpec::direct(7103).with_peer(0xe4), token_c);
    let root_c = attach_walk(&rig, conn_c, &mut client_c, token_c);
    assert!(matches!(walk(&rig, conn_c, &mut client_c, 2, 1, root_c, 2, &[b"file"]).msg, Msg::Rwalk { .. }));

    // Detach one session, then fatal root loss closes every active and detached session.
    let _detached = rig.instance.step_detach(conn_b, 100).expect("detach B");
    assert_eq!(rig.instance.active_count(), 2);
    assert_eq!(rig.instance.detached_count(), 1);
    rig.instance.fail_root_loss(0);
    assert_eq!(rig.instance.shutdown_generation(), 1);
    assert_eq!(rig.instance.fatal_reason(), Some("mesh: export root lost"));
    assert_eq!(rig.instance.active_count(), 0);
    assert_eq!(rig.instance.detached_count(), 0);
    assert!(rig.instance.publication().fatal_reason().is_some());
    assert!(rig.instance.active_connection_ids().is_empty());
    let mut pkt = client_a
        .seal(
            wire::TSTAT,
            9,
            [0u8; 8],
            &Exts::default(),
            &body(&Msg::Tstat { fid: 2 }),
            0,
        )
        .unwrap();
    assert!(rig.instance.step_packet(conn_a, &mut pkt, 0).is_err());
    assert!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_a).is_empty()));
    assert!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_b).is_empty()));
    let _ = conn_c;
}

fn read_mesh_status() -> String {
    let root = port::mesh::attach(b"").expect("#m attach");
    let mut status = port::mesh::walk(&root, b"status").expect("status walk");
    status = port::mesh::open(&status, OREAD).expect("status open");
    let mut buf = [0u8; 512];
    let n = port::mesh::read(&mut status, &mut buf, u64::MAX).expect("status read") as usize;
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[test]
fn status_accept_mount_and_connection_rows_cleaned() {
    let _serial = serial();
    let rig = Rig::with_components(
        TestAuthority::new(102),
        &PolicyConfig::base(WIDE_UID),
        ExportMode::ReadWrite,
        TelemetryMode::Mesh,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let before = read_mesh_status();
    assert!(before.contains("accepts="), "status exposes accept counter: {before}");
    assert!(before.contains("mounts="), "status exposes mount counter: {before}");
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0xa4; 32];
    let token_b = [0xa5; 32];
    let (mut client_a, conn_a, _, _) =
        admit(&rig, conn_a, &CredentialSpec::direct(7201).with_peer(0xe5), token_a);
    let (mut client_b, conn_b, _, _) =
        admit(&rig, conn_b, &CredentialSpec::direct(7202).with_peer(0xe6), token_b);
    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    assert!(matches!(walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"file"]).msg, Msg::Rwalk { .. }));
    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    assert!(matches!(walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"file"]).msg, Msg::Rwalk { .. }));
    assert_eq!(rig.instance.accepted_count(), 2);
    assert!(stats_row_present(conn_a));
    assert!(stats_row_present(conn_b));
    assert_eq!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_a).len()), 2);
    assert_eq!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_b).len()), 2);

    let _detached = rig.instance.step_detach(conn_b, 100).expect("detach B");
    assert!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_b).len()) == 2);
    assert!(stats_row_present(conn_b));
    assert_eq!(rig.instance.step_expire_detached(100 + DETACHED_TTL_MS), 1);
    assert!(!stats_row_present(conn_b), "expired connection row cleaned");
    assert!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_b).is_empty()));

    rig.instance.shutdown("mesh: export root lost", 0);
    assert!(rig.instance.active_connection_ids().is_empty());
    assert!(!stats_row_present(conn_a), "closed connection row cleaned");
    assert!(rig.instance.with_index(|idx| idx.entries_for_connection(conn_a).is_empty()));
    // The host-constructed instance does not own the global listener status
    // row (`note_status_accept`/`note("exporting")` belong to the kernel accept
    // loop), but the instance counters and per-connection rows are fully
    // cleaned and the status surface remains well-formed.
    let after = read_mesh_status();
    assert!(after.contains("accepts="), "status accepts field: {after}");
    assert!(after.contains("mounts="), "status mounts field: {after}");
    assert_eq!(rig.instance.accepted_count(), 2);
    assert_eq!(rig.instance.shutdown_generation(), 1);
    assert_eq!(rig.instance.fatal_reason(), Some("mesh: export root lost"));
    assert!(rig.instance.publication().fatal_reason().is_some());
}

#[test]
fn rename_between_restricted_scopes_and_descendants_updates_atomically() {
    let _serial = serial();
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.rules = vec![
        (0, 1, PermMask::WALK | PermMask::CREATE | PermMask::WSTAT | PermMask::STAT | PermMask::READ, PermMask::EMPTY),
        (1, 1, PermMask::ALL_V1, PermMask::EMPTY),
        (2, 1, PermMask::WALK | PermMask::READ | PermMask::WSTAT, PermMask::EMPTY),
    ];
    let rig = Rig::new(103, &cfg, ExportMode::ReadWrite);
    let conn_a = rig.instance.begin_accept().expect("accept A");
    let conn_b = rig.instance.begin_accept().expect("accept B");
    let token_a = [0xa6; 32];
    let token_b = [0xa7; 32];
    let attach_vfs = |mnt: &Arc<Mnt>| -> Box<dyn ExportVfs> {
        let root = attach_fixture(mnt, b"alice");
        Box::new(ChanVfs::standalone(root, true).expect("chan vfs"))
    };
    let (mut client_a, conn_a, _) = admit_with_vfs(
        &rig,
        conn_a,
        &CredentialSpec::direct(7301).with_peer(0xe7),
        token_a,
        0,
        attach_vfs(&rig.mnt),
    );
    let (mut client_b, conn_b, _) = admit_with_vfs(
        &rig,
        conn_b,
        &CredentialSpec::direct(7302).with_peer(0xe8),
        token_b,
        0,
        attach_vfs(&rig.mnt),
    );
    let root_a = attach_walk(&rig, conn_a, &mut client_a, token_a);
    let root_b = attach_walk(&rig, conn_b, &mut client_b, token_b);
    let wa_dir = walk(&rig, conn_a, &mut client_a, 2, 1, root_a, 2, &[b"dir"]);
    assert!(matches!(wa_dir.msg, Msg::Rwalk { .. }), "A dir: {:?}", wa_dir.msg);
    let wa_child = walk(&rig, conn_a, &mut client_a, 3, 2, wa_dir.handle, 3, &[b"child"]);
    assert!(matches!(wa_child.msg, Msg::Rwalk { .. }), "A child: {:?}", wa_child.msg);
    let wa_alias = walk(&rig, conn_a, &mut client_a, 4, 1, root_a, 4, &[b"dir"]);
    assert!(matches!(wa_alias.msg, Msg::Rwalk { .. }));
    let wb_dir = walk(&rig, conn_b, &mut client_b, 2, 1, root_b, 2, &[b"dir"]);
    assert!(matches!(wb_dir.msg, Msg::Rwalk { .. }));
    let wb_child = walk(&rig, conn_b, &mut client_b, 3, 2, wb_dir.handle, 3, &[b"child"]);
    assert!(matches!(wb_child.msg, Msg::Rwalk { .. }));
    let wb_alias = walk(&rig, conn_b, &mut client_b, 4, 1, root_b, 4, &[b"dir"]);
    assert!(matches!(wb_alias.msg, Msg::Rwalk { .. }));
    assert!(rig.backend.state().nodes.contains_key(&vec![b"dir".to_vec(), b"child".to_vec()]));

    // Holding the exclusive gate rejects rename before any backend mutation.
    let gate = rig.instance.rename_gate().try_exclusive().expect("exclusive gate");
    let blocked = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TWSTAT,
        5,
        wa_dir.handle,
        &Exts::default(),
        &Msg::Twstat {
            fid: 2,
            stat: wstat_record(b"moved", u32::MAX, u64::MAX, b"", b"", b""),
        },
        0,
    );
    assert_error(&blocked, b"rename gate busy");
    assert!(rig.backend.state().nodes.contains_key(&vec![b"dir".to_vec(), b"child".to_vec()]));
    assert_eq!(
        rig.instance.with_index(|idx| idx.get(conn_a, 2).map(|e| e.path.clone())),
        Some(b"/dir".to_vec())
    );
    drop(gate);

    let renamed = rpc(
        &rig,
        conn_a,
        &mut client_a,
        wire::TWSTAT,
        6,
        wa_dir.handle,
        &Exts::default(),
        &Msg::Twstat {
            fid: 2,
            stat: wstat_record(b"moved", u32::MAX, u64::MAX, b"", b"", b""),
        },
        0,
    );
    assert!(matches!(renamed.msg, Msg::Rwstat), "rename failed: {:?}", renamed.msg);
    {
        let state = rig.backend.state();
        assert!(state.nodes.contains_key(&vec![b"moved".to_vec(), b"child".to_vec()]));
        assert!(!state.nodes.contains_key(&vec![b"dir".to_vec(), b"child".to_vec()]));
    }
    // All FIDs of both connections and same-QID aliases moved atomically.
    for (conn, fid, want) in [
        (conn_a, 2, b"/moved".to_vec()),
        (conn_a, 3, b"/moved/child".to_vec()),
        (conn_a, 4, b"/moved".to_vec()),
        (conn_b, 2, b"/moved".to_vec()),
        (conn_b, 3, b"/moved/child".to_vec()),
        (conn_b, 4, b"/moved".to_vec()),
    ] {
        let entry = rig
            .instance
            .with_index(|idx| idx.get(conn, fid).cloned())
            .unwrap_or_else(|| panic!("missing index entry conn={conn} fid={fid}"));
        assert_eq!(entry.path, want, "conn={conn} fid={fid}");
        assert_eq!(entry.scope_id, 2, "new /moved scope installed for conn={conn} fid={fid}");
    }
    // The other connection's open handle now authorizes against /moved, not
    // the old /dir scope: STAT was allowed on /dir but is absent on /moved.
    let denied = rpc(
        &rig,
        conn_b,
        &mut client_b,
        wire::TSTAT,
        7,
        wb_child.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 3 },
        0,
    );
    assert_error(&denied, b"permission denied");
    // And the backend tree is visible at the new path.
    let wnew = walk(&rig, conn_b, &mut client_b, 8, 1, root_b, 5, &[b"moved", b"child"]);
    assert!(matches!(wnew.msg, Msg::Rwalk { .. }), "new path walk: {:?}", wnew.msg);
    rig.instance.shutdown("mesh: test cleanup", 0);
}

#[test]
fn mount_writes_roundtrip_and_errors_propagate() {
    let _serial = serial();
    let rig = Rig::new(105, &PolicyConfig::base(WIDE_UID), ExportMode::ReadWrite);
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0xa8; 32];
    let root_vfs = {
        let root = attach_fixture(&rig.mnt, b"alice");
        Box::new(ChanVfs::standalone(root, true).expect("chan vfs"))
    };
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(7401).with_peer(0xe9),
        token,
        0,
        root_vfs,
    );
    let attach_root = |client: &mut Session, fid: u32, tag: u16| -> [u8; 8] {
        let r = rpc(
            &rig,
            conn,
            client,
            wire::TATTACH,
            tag,
            [0u8; 8],
            &Exts { cap_token: Some(&token), ..Exts::default() },
            &Msg::Tattach {
                fid,
                afid: u32::MAX,
                uname: b"alice".to_vec(),
                aname: Vec::new(),
            },
            0,
        );
        assert!(matches!(r.msg, Msg::Rattach { .. }), "attach fid {fid}: {:?}", r.msg);
        r.handle
    };
    let root_h = attach_root(&mut client, 1, 1);

    // The client cannot select an arbitrary root with a non-empty attach aname.
    let bad_attach = rpc(
        &rig,
        conn,
        &mut client,
        wire::TATTACH,
        2,
        [0u8; 8],
        &Exts { cap_token: Some(&token), ..Exts::default() },
        &Msg::Tattach {
            fid: 10,
            afid: u32::MAX,
            uname: b"alice".to_vec(),
            aname: b"/dir".to_vec(),
        },
        0,
    );
    assert_error(&bad_attach, b"certified scope refused");

    // Create the file on the root fid, write, read back.
    let created = rpc(
        &rig,
        conn,
        &mut client,
        wire::TCREATE,
        4,
        root_h,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"made".to_vec(), perm: 0o666, mode: ORDWR as u8 },
        0,
    );
    assert!(matches!(created.msg, Msg::Rcreate { .. }), "create: {:?}", created.msg);
    let handle = created.handle;
    let written = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        5,
        handle,
        &Exts::default(),
        &Msg::Twrite { fid: 1, offset: 0, data: b"mount-write".to_vec() },
        0,
    );
    assert!(matches!(written.msg, Msg::Rwrite { count: 11 }), "write: {:?}", written.msg);
    let read = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREAD,
        6,
        handle,
        &Exts::default(),
        &Msg::Tread { fid: 1, offset: 0, count: 64 },
        0,
    );
    match read.msg {
        Msg::Rread { data } => assert_eq!(data, b"mount-write"),
        other => panic!("readback: {other:?}"),
    }
    let stat = rpc(
        &rig,
        conn,
        &mut client,
        wire::TSTAT,
        7,
        handle,
        &Exts::default(),
        &Msg::Tstat { fid: 1 },
        0,
    );
    assert!(matches!(stat.msg, Msg::Rstat { .. }), "stat: {:?}", stat.msg);

    // Rename through wstat, then observe the new name from a fresh root fid.
    let renamed = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWSTAT,
        8,
        handle,
        &Exts::default(),
        &Msg::Twstat {
            fid: 1,
            stat: wstat_record(b"renamed", u32::MAX, u64::MAX, b"", b"", b""),
        },
        0,
    );
    assert!(matches!(renamed.msg, Msg::Rwstat), "rename: {:?}", renamed.msg);
    let root2 = attach_root(&mut client, 4, 9);
    let walk_new = walk(&rig, conn, &mut client, 10, 4, root2, 6, &[b"renamed"]);
    assert!(matches!(walk_new.msg, Msg::Rwalk { .. }), "walk renamed: {:?}", walk_new.msg);
    let missing = walk(&rig, conn, &mut client, 11, 4, root2, 7, &[b"missing"]);
    assert_error(&missing, b"no such file");

    // Duplicate create and backend errors propagate as Rerror without fallback.
    let root3 = attach_root(&mut client, 8, 12);
    let dup = rpc(
        &rig,
        conn,
        &mut client,
        wire::TCREATE,
        13,
        root3,
        &Exts::default(),
        &Msg::Tcreate { fid: 8, name: b"renamed".to_vec(), perm: 0o666, mode: ORDWR as u8 },
        0,
    );
    assert!(matches!(dup.msg, Msg::Rerror { .. }), "duplicate create Rerror: {:?}", dup.msg);
    let overflow = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        14,
        handle,
        &Exts::default(),
        &Msg::Twrite { fid: 1, offset: u64::MAX, data: b"x".to_vec() },
        0,
    );
    assert!(matches!(overflow.msg, Msg::Rerror { .. }), "overflow error: {:?}", overflow.msg);

    // Remove the file and verify it is gone; removing the root is refused.
    let removed = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREMOVE,
        15,
        handle,
        &Exts::default(),
        &Msg::Tremove { fid: 1 },
        0,
    );
    assert!(matches!(removed.msg, Msg::Rremove), "remove: {:?}", removed.msg);
    let gone = walk(&rig, conn, &mut client, 16, 4, root2, 9, &[b"renamed"]);
    assert_error(&gone, b"no such file");
    let root4 = attach_root(&mut client, 11, 17);
    let root_remove = rpc(
        &rig,
        conn,
        &mut client,
        wire::TREMOVE,
        18,
        root4,
        &Exts::default(),
        &Msg::Tremove { fid: 11 },
        0,
    );
    assert!(matches!(root_remove.msg, Msg::Rerror { .. }), "root remove refused: {:?}", root_remove.msg);

    // Read-only mode still refuses writes honestly.
    let ro_cfg = PolicyConfig::base(WIDE_UID);
    let ro_rig = Rig::with_components(
        TestAuthority::new(106),
        &ro_cfg,
        ExportMode::ReadOnly,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        None,
    );
    let ro_root = {
        let root = attach_fixture(&ro_rig.mnt, b"alice");
        Box::new(ChanVfs::standalone(root, false).expect("ro chan vfs"))
    };
    let ro_conn = ro_rig.instance.begin_accept().expect("accept ro");
    let ro_token = [0xa9; 32];
    let (mut ro_client, ro_conn, _) = admit_with_vfs(
        &ro_rig,
        ro_conn,
        &CredentialSpec::direct(7402).with_peer(0xea),
        ro_token,
        0,
        ro_root,
    );
    let ro_root_h = attach_walk(&ro_rig, ro_conn, &mut ro_client, ro_token);
    let ro_w = walk(&ro_rig, ro_conn, &mut ro_client, 2, 1, ro_root_h, 2, &[b"file"]);
    assert!(matches!(ro_w.msg, Msg::Rwalk { .. }));
    let ro_open = open_fid(&ro_rig, ro_conn, &mut ro_client, 3, 2, ro_w.handle, ORDWR as u8);
    if matches!(ro_open.msg, Msg::Ropen { .. }) {
        let ro_write = rpc(
            &ro_rig,
            ro_conn,
            &mut ro_client,
            wire::TWRITE,
            4,
            ro_open.handle,
            &Exts::default(),
            &Msg::Twrite { fid: 2, offset: 0, data: b"x".to_vec() },
            0,
        );
        assert_error(&ro_write, b"mesh: export is read-only");
    }
    let ro_create = rpc(
        &ro_rig,
        ro_conn,
        &mut ro_client,
        wire::TCREATE,
        5,
        ro_root_h,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"made".to_vec(), perm: 0o666, mode: OWRITE as u8 },
        0,
    );
    assert_error(&ro_create, b"mesh: export is read-only");
    rig.instance.shutdown("mesh: test cleanup", 0);
    ro_rig.instance.shutdown("mesh: test cleanup", 0);
}

/// A connection's loop asks how long to wait for a frame.  A reply held for
/// pacing shortens that to when it falls due, and nothing held leaves the
/// whole wait: a paced client is answered when its wait is up, not when the
/// loop's idle read happens to end.
#[test]
fn a_held_reply_tells_the_connection_loop_when_to_wake() {
    let _serial = serial();
    // 10 kB/s with a 100-byte burst: a second 80-byte write right after the
    // first is held 6 ms.
    let mut cfg = PolicyConfig::base(WIDE_UID);
    cfg.quota = quota_file_profile(10_000, 100, false);
    let rig = Rig::with_components(
        TestAuthority::new(107),
        &cfg,
        ExportMode::ReadWrite,
        TelemetryMode::None,
        Arc::new(PrincipalMeterTable::new()),
        Some(new_hub()),
    );
    let conn = rig.instance.begin_accept().expect("accept");
    let token = [0x9d; 32];
    let (mut client, conn, _) = admit_with_vfs(
        &rig,
        conn,
        &CredentialSpec::direct(6801).with_peer(0xd5),
        token,
        0,
        leased_simple_vfs(),
    );
    let root = attach_walk(&rig, conn, &mut client, token);
    let w = walk(&rig, conn, &mut client, 2, 1, root, 2, &[b"file"]);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let o = open_fid(&rig, conn, &mut client, 3, 2, w.handle, ORDWR as u8);
    assert!(matches!(o.msg, Msg::Ropen { .. }));
    assert_eq!(rig.instance.deferred_wait_ms(conn, 0), None, "nothing is held");

    let w1 = rpc(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        4,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'A'; 80] },
        0,
    );
    assert!(matches!(w1.msg, Msg::Rwrite { count: 80 }));
    assert_eq!(rig.instance.deferred_wait_ms(conn, 0), None, "an answered write holds nothing");

    let w2 = rpc_replies(
        &rig,
        conn,
        &mut client,
        wire::TWRITE,
        5,
        o.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: vec![b'B'; 80] },
        0,
    );
    assert!(w2.is_empty(), "the second write is held for pacing");
    assert_eq!(rig.instance.deferred_wait_ms(conn, 0), Some(6), "six milliseconds until it is due");
    assert_eq!(rig.instance.deferred_wait_ms(conn, 4), Some(2));
    assert_eq!(rig.instance.deferred_wait_ms(conn, 6), Some(0), "due: the next read gives way");
    assert_eq!(rig.instance.deferred_wait_ms(conn, 9), Some(0), "past due: no negative wait");

    assert!(rig.instance.step_deferred(conn, 5).expect("nothing due yet").is_empty());
    assert_eq!(rig.instance.step_deferred(conn, 6).expect("the due reply").len(), 1);
    assert_eq!(rig.instance.deferred_wait_ms(conn, 6), None, "answered: nothing is held");
    rig.instance.shutdown("mesh: test cleanup", 0);
}
