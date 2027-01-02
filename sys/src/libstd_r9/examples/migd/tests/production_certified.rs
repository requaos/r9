//! Plan 06-25 production certified migration pins (RED first).
//!
//! These tests compile against the inherited 06-22 tree and assert the
//! production gaps named in the 06-25 plan: empty OsSource migration state,
//! no-op RemoteTarget validation/activation, unsafe lost-Prepare/Commit
//! rollback, post-Commit rollback, and false success with source_reaped=false.

use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::login::{ParsedLogin, SessionId};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Serial, Subject, Uid,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;

use migd::domstate::{
    MigratedLeaseState, MigratedQuotaState, MigratedReplayState, MigratedSessionState,
    MigratedStreamState, build_ticket, MigrationTicketInputs,
};
use migd::engine::{
    AbortOutcome, BeginRequest, DirtyHarvest, MigError, MigSource, MigTarget, MigrationAuthority,
    MigrationConfig, ProcSnapshot, SessionState, SessionStatus, SourceStats, migrate_ticketed,
};
use migd::migration_wire::{
    DIRTY_FLAG_FROZEN_FINAL, DirtyDomain, DirtyMapHeader, DirtySegmentDesc, MigArch,
    RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, RreclaimBatchHdr, SEG_FLAG_READ, SEG_FLAG_WRITE,
    SnapFdPayload, SnapFdRecord, StatefulHandle, TreclaimBatchHdr, VolatilityClass,
};
use migd::os_backend::{OsSource, RemoteTarget};
use migd::sim::{SimProcess, SimTarget};
use migd::vfs::MigFs;
use port::proc_mig::{MigSegmentsLayout, ProcDirtyData, ProcSnapData, ProcSnapThread, encode_proc_dirty, encode_identified, encode_proc_snap};
use r9_domstate::record::{MigrationRecord, MigrationState};

fn tempdir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("migd-prodcert-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn test_page(vpage: u64) -> [u8; 4096] {
    let mut page = [0u8; 4096];
    for (i, byte) in page.iter_mut().enumerate() {
        *byte = ((vpage.wrapping_mul(29).wrapping_add(i as u64)) & 0xff) as u8;
    }
    page
}

fn login_block() -> Vec<u8> {
    let domain = Domain([0xab; 16]);
    let uid = Uid::new(9007199254740993).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: IssuerId::new([4; 16]).unwrap(),
            serial: Serial::new(4294967298).unwrap(),
        },
        subject: Subject::User(uid),
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 12,
        static_x25519_pub: [11; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[55; 32]),
    };
    let groups = IdSet64::from_sorted_unique(&[0, 63, 64, 4294967297]).unwrap();
    let leaf = BundledCertificate::sign(fields, &groups, &[33; 32]).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    let block = ParsedLogin::encode(&credential, SessionId([0x5a; 16]), domain, &groups).unwrap();
    port::principal::bind_migrated(100_000, &block).unwrap();
    block
}

fn cfg() -> MigrationConfig {
    MigrationConfig {
        export_id: [0xE1; 16],
        logical_session_id: [0x51; 16],
        session_version: 1,
        handoff_nonce: 99,
        ..MigrationConfig::default()
    }
}

fn state() -> MigratedSessionState {
    MigratedSessionState {
        export_id: [0xE1; 16],
        logical_session_id: [0x51; 16],
        session_version: 1,
        fids: Vec::new(),
        streams: vec![MigratedStreamState {
            stream_id: 7,
            fid: 3,
            readable: true,
            writable: true,
            credit: 4096,
            committed: 8192,
        }],
        leases: vec![MigratedLeaseState { resource: 3, generation: 11, mode: 2 }],
        quota: MigratedQuotaState { byte_debt: 4096, op_debt: 8, reservation_id: [0x55; 16] },
        replay: MigratedReplayState { records: vec![b"replay".to_vec()], high_water_mark: 3 },
        deferred_tags: Vec::new(),
        authoritative_digest: None,
        authoritative_resources: None,
        adoption_blob: Vec::new(),
    }
}

fn prepared_ticket(cfg: &MigrationConfig, manifest: &MigratedSessionState) -> MigrationRecord {
    build_ticket(MigrationTicketInputs {
        migration_id: [0xB6; 16],
        domain: [0x31; 16],
        cluster_id: [0x33; 16],
        src_node_id: [1; 16],
        src_node_incarnation: 1,
        dst_node_id: [2; 16],
        dst_node_incarnation: 2,
        export_id: cfg.export_id,
        logical_session_id: cfg.logical_session_id,
        expected_session_version: cfg.session_version,
        batch_nonce: cfg.handoff_nonce,
        caller_context_digest: [0x71; 32],
        live_swap_request_fingerprint: [0x72; 32],
        fid_stream_state_digest: manifest.fid_stream_state_digest(),
        required_bytes: manifest.required_bytes(),
        required_ops: manifest.required_ops(),
        required_fids: manifest.required_fids(),
        required_streams: manifest.required_streams(),
        operation_journal_high_water_mark: manifest.replay.high_water_mark,
        issued_unix_ms: 1000,
    })
    .unwrap()
}

struct NoopAuthority {
    ticket: Option<MigrationRecord>,
    commit: bool,
}

impl MigrationAuthority for NoopAuthority {
    fn prepare(
        &mut self,
        manifest: &MigratedSessionState,
        cfg: &MigrationConfig,
    ) -> Result<MigrationRecord, MigError> {
        let ticket = prepared_ticket(cfg, manifest);
        self.ticket = Some(ticket.clone());
        Ok(ticket)
    }
    fn mint_source_proof(
        &mut self,
        _ticket: &MigrationRecord,
        _src_node_id: [u8; 16],
        _dst_node_id: [u8; 16],
        _batch_nonce: u64,
    ) -> Result<[u8; 32], MigError> {
        Ok([0xA7; 32])
    }
    fn reclaim(
        &mut self,
        _ticket: &MigrationRecord,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        _proof: &[u8; 32],
    ) -> Result<(RreclaimBatchHdr, Vec<port::migration_wire::ReclaimSwapResult>), MigError> {
        let results = entries
            .iter()
            .map(|entry| port::migration_wire::ReclaimSwapResult {
                fgrp_fd: entry.fgrp_fd,
                granted_lease_mode: entry.requested_lease_mode,
                active_handle: StatefulHandle {
                    r#gen: entry.handle.r#gen.wrapping_add(1).max(1),
                    ..entry.handle
                },
                inherited_lease_gen: entry.expected_lease_gen,
            })
            .collect();
        Ok((
            RreclaimBatchHdr {
                status: RECLAIM_STATUS_COMMITTED,
                committed_count: entries.len() as u16,
                first_failed_idx: 0,
                server_epoch: 1,
                batch_nonce: batch.batch_nonce,
            },
            results,
        ))
    }
    fn commit(&mut self, _ticket: &MigrationRecord) -> Result<(), MigError> {
        if self.commit {
            Ok(())
        } else {
            Err(MigError::RecoveryRequired("lost commit reply".into()))
        }
    }
    fn abort(&mut self, _ticket: Option<&MigrationRecord>, _cfg: &MigrationConfig) -> AbortOutcome {
        AbortOutcome::RolledBack
    }
}

struct LostPrepareAuthority;

impl MigrationAuthority for LostPrepareAuthority {
    fn prepare(
        &mut self,
        _manifest: &MigratedSessionState,
        _cfg: &MigrationConfig,
    ) -> Result<MigrationRecord, MigError> {
        Err(MigError::RecoveryRequired("lost prepare reply".into()))
    }
    fn mint_source_proof(
        &mut self,
        _ticket: &MigrationRecord,
        _src_node_id: [u8; 16],
        _dst_node_id: [u8; 16],
        _batch_nonce: u64,
    ) -> Result<[u8; 32], MigError> {
        Ok([0xA7; 32])
    }
    fn reclaim(
        &mut self,
        _ticket: &MigrationRecord,
        _batch: &TreclaimBatchHdr,
        _entries: &[ReclaimSwapEntry],
        _proof: &[u8; 32],
    ) -> Result<(RreclaimBatchHdr, Vec<port::migration_wire::ReclaimSwapResult>), MigError> {
        Err(MigError::Target("unreachable".into()))
    }
    fn commit(&mut self, _ticket: &MigrationRecord) -> Result<(), MigError> {
        Ok(())
    }
    fn abort(&mut self, _ticket: Option<&MigrationRecord>, _cfg: &MigrationConfig) -> AbortOutcome {
        AbortOutcome::RolledBack
    }
}

struct SpyTarget {
    inner: SimTarget,
    validated: Arc<AtomicUsize>,
    activated: Arc<AtomicUsize>,
}

impl MigTarget for SpyTarget {
    fn arch(&self) -> MigArch {
        self.inner.arch()
    }
    fn free_ram_mb(&self) -> u64 {
        self.inner.free_ram_mb()
    }
    fn node_id(&self) -> [u8; 16] {
        self.inner.node_id()
    }
    fn alloc_session(&mut self) -> u32 {
        self.inner.alloc_session()
    }
    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> {
        self.inner.begin_session(sid, req)
    }
    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> {
        self.inner.install_key(sid, generation, key)
    }
    fn stage_page(&mut self, sid: u32, seal: migd::PageSeal<'_>) -> Result<(), MigError> {
        self.inner.stage_page(sid, seal)
    }
    fn materialize_retiring_generation(&mut self, sid: u32, generation: u32) -> Result<usize, MigError> {
        self.inner.materialize_retiring_generation(sid, generation)
    }
    fn install_segments(&mut self, sid: u32, bytes: &[u8]) -> Result<(), MigError> {
        self.inner.install_segments(sid, bytes)
    }
    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError> {
        self.inner.install_snapshot(sid, snapshot)
    }
    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> {
        self.inner.install_snapshot_raw(sid, raw)
    }
    fn reclaim(
        &mut self,
        sid: u32,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        key: &[u8; 32],
    ) -> Result<RreclaimBatchHdr, MigError> {
        self.inner.reclaim(sid, batch, entries, key)
    }
    fn validate_migration_state(
        &mut self,
        _sid: u32,
        _state: &MigratedSessionState,
        _results: &[port::migration_wire::ReclaimSwapResult],
    ) -> Result<(), MigError> {
        self.validated.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn activate_migration_state(&mut self, _sid: u32, _state: &MigratedSessionState) -> Result<(), MigError> {
        self.activated.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn commit(&mut self, sid: u32) -> Result<u32, MigError> {
        self.inner.commit(sid)
    }
    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> {
        self.inner.abort(sid, reason)
    }
    fn session_status(&self, sid: u32) -> Option<SessionStatus> {
        self.inner.session_status(sid)
    }
    fn fault_decrypt(&mut self, sid: u32, vpage: u64) -> Result<Option<[u8; 4096]>, MigError> {
        self.inner.fault_decrypt(sid, vpage)
    }
}

#[test]
fn production_os_source_exposes_required_certified_state() {
    let root = tempdir("proc");
    let pid = 77u32;
    let dir = root.join(pid.to_string());
    fs::create_dir_all(&dir).unwrap();
    let segments = vec![DirtySegmentDesc {
        base_page: 0,
        page_count: 8,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
        volatility: VolatilityClass::Leased,
        backing_score: [0u8; 32],
    }];
    let layout = MigSegmentsLayout {
        segments: segments.clone(),
        heap: (0, 8 << 12),
        stack: (0, 0),
        tos: (0, 0),
        entry: 0x1000,
    };
    fs::write(dir.join("segments"), layout.to_bytes().unwrap()).unwrap();
    let dirty = encode_proc_dirty(&ProcDirtyData {
        arch: MigArch::X86_64,
        frozen: false,
        cleared: true,
        generation: 1,
        mm_epoch: 7,
        proc_sec_flags: 0,
        segments,
        dirty_vpages: vec![1],
    })
    .unwrap();
    fs::write(dir.join("dirty"), &dirty).unwrap();
    let mut mem = Vec::new();
    for vpage in 0..8u64 {
        mem.extend_from_slice(&test_page(vpage));
    }
    fs::write(dir.join("mem"), &mem).unwrap();
    let block = login_block();
    let snap = encode_proc_snap(
        &ProcSnapData {
            arch: MigArch::X86_64,
            pid,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 16], stack: vec![2; 8] }],
            fds: vec![SnapFdRecord {
                fd: 3,
                open_mode: 0x82,
                mount_slot: 0,
                offset: 4096,
                payload: SnapFdPayload::Stateful {
                    handle: StatefulHandle { slot_idx: 9, r#gen: 3, shard_id: 1, flags: 0, epoch: 7 },
                    lease_generation: 11,
                    volatility: VolatilityClass::Leased,
                    chan_untrusted_wire: false,
                },
            }],
            ns_mounts: Vec::new(),
            ext: None,
        },
        &block,
    )
    .unwrap();
    fs::write(dir.join("snap"), &snap).unwrap();
    fs::write(dir.join("ctl"), b"").unwrap();
    let mut source = OsSource::open_in(&root, pid).expect("open OsSource");
    source.attach_certified_state(migd::domstate::CertifiedExportSnapshot {
        export_id: [0xE1; 16],
        logical_session_id: [0x51; 16],
        session_version: 1,
        fids: vec![migd::domstate::MigratedFidState {
            fd: 3,
            stateful: true,
            handle: StatefulHandle { slot_idx: 9, r#gen: 3, shard_id: 1, flags: 0, epoch: 7 }.to_wire(),
            open_mode: 0x82,
            open_format: 1,
            offset: 4096,
            volatility: VolatilityClass::Leased.as_byte(),
            lease_generation: 11,
        }],
        streams: vec![MigratedStreamState { stream_id: 7, fid: 3, readable: true, writable: true, credit: 4096, committed: 8192 }],
        leases: vec![MigratedLeaseState { resource: 3, generation: 11, mode: 2 }],
        quota: MigratedQuotaState { byte_debt: 4096, op_debt: 8, reservation_id: [0x55; 16] },
        replay: MigratedReplayState { records: vec![b"replay".to_vec()], high_water_mark: 3 },
        deferred_tags: Vec::new(),
        policy_seq: 7,
        meter_generation: 9,
        caller_context_digest: [0x71; 32],
        journal_high_water_mark: 1,
        journal_backed_up_high_water_mark: 1,
        required_bytes: 4096,
        required_ops: 8,
        required_fids: 1,
        required_streams: 1,
        export_manifest_digest: [0x72; 32],
        source_capability: [0x73; 32],
        adoption_blob: Vec::new(),
    }).unwrap();
    source.freeze().unwrap();
    let snapshot = source.snapshot().unwrap();
    assert!(!source.migration_streams().is_empty(), "production certified source lacks stream state");
    assert!(!source.migration_leases(&snapshot).is_empty(), "production certified source lacks lease state");
    assert!(source.migration_quota().byte_debt > 0, "production certified source lacks quota state");
    assert!(!source.migration_replay().records.is_empty(), "production certified source lacks replay state");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn remote_target_validation_and_activation_are_observable() {
    let validated = Arc::new(AtomicUsize::new(0));
    let activated = Arc::new(AtomicUsize::new(0));
    let v = Arc::clone(&validated);
    let a = Arc::clone(&activated);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap().to_string();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let target = SpyTarget { inner: SimTarget::new(MigArch::X86_64, 4096), validated: v, activated: a };
        let mut fs = MigFs::new(target);
        let _ = r9_9p::serve(&mut stream, &mut fs);
        fs
    });
    let mut remote = RemoteTarget::connect_with(&addr, MigArch::X86_64, 4096)
        .expect("connect")
        .with_node_id([2; 16]);
    let sid = remote.alloc_session();
    let begin = BeginRequest {
        arch: MigArch::X86_64,
        pid: 1,
        sec_flags: 0,
        mm_epoch: 1,
        ram_pages: 1,
    };
    remote.begin_session(sid, &begin).expect("begin");
    let st = state();
    remote.validate_migration_state(sid, &st, &[]).expect("validate");
    remote.activate_migration_state(sid, &st).expect("activate");
    drop(remote);
    let _fs = handle.join().unwrap();
    assert_eq!(validated.load(Ordering::Relaxed), 1, "remote validation was a no-op");
    assert_eq!(activated.load(Ordering::Relaxed), 1, "remote activation was a no-op");
}

#[test]
fn lost_prepare_keeps_source_fenced() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 8);
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    let mut authority = LostPrepareAuthority;
    let err = migrate_ticketed(&mut source, &mut target, &cfg(), &mut authority)
        .expect_err("lost prepare must fail");
    assert!(matches!(err, MigError::RecoveryRequired(_)));
    assert!(source.frozen(), "lost Prepare thawed a possibly fenced source");
    assert_eq!(source.thaw_count, 0);
}

#[test]
fn lost_commit_keeps_source_fenced_and_does_not_abort_committed_target() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 8);
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    let mut authority = NoopAuthority { ticket: None, commit: false };
    let err = migrate_ticketed(&mut source, &mut target, &cfg(), &mut authority)
        .expect_err("lost commit must fail");
    assert!(matches!(err, MigError::RecoveryRequired(_)));
    assert!(source.frozen(), "lost Commit thawed the source");
    assert_eq!(source.thaw_count, 0);
    assert_ne!(
        target.session_status(1).map(|s| s.state),
        Some(SessionState::Aborted),
        "lost Commit rolled back the destination"
    );
}

struct CommitFailTarget {
    inner: SimTarget,
}

impl MigTarget for CommitFailTarget {
    fn arch(&self) -> MigArch { self.inner.arch() }
    fn free_ram_mb(&self) -> u64 { self.inner.free_ram_mb() }
    fn node_id(&self) -> [u8; 16] { self.inner.node_id() }
    fn alloc_session(&mut self) -> u32 { self.inner.alloc_session() }
    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError> { self.inner.begin_session(sid, req) }
    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError> { self.inner.install_key(sid, generation, key) }
    fn stage_page(&mut self, sid: u32, seal: migd::PageSeal<'_>) -> Result<(), MigError> { self.inner.stage_page(sid, seal) }
    fn materialize_retiring_generation(&mut self, sid: u32, generation: u32) -> Result<usize, MigError> { self.inner.materialize_retiring_generation(sid, generation) }
    fn install_segments(&mut self, sid: u32, bytes: &[u8]) -> Result<(), MigError> { self.inner.install_segments(sid, bytes) }
    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError> { self.inner.install_snapshot(sid, snapshot) }
    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> { self.inner.install_snapshot_raw(sid, raw) }
    fn reclaim(&mut self, sid: u32, batch: &TreclaimBatchHdr, entries: &[ReclaimSwapEntry], key: &[u8; 32]) -> Result<RreclaimBatchHdr, MigError> { self.inner.reclaim(sid, batch, entries, key) }
    fn commit(&mut self, _sid: u32) -> Result<u32, MigError> { Err(MigError::Target("post-commit target activation failed".into())) }
    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError> { self.inner.abort(sid, reason) }
    fn session_status(&self, sid: u32) -> Option<SessionStatus> { self.inner.session_status(sid) }
    fn fault_decrypt(&mut self, sid: u32, vpage: u64) -> Result<Option<[u8; 4096]>, MigError> { self.inner.fault_decrypt(sid, vpage) }
}

#[test]
fn post_commit_failure_never_rolls_back_or_thaws() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 8);
    let mut target = CommitFailTarget { inner: SimTarget::new(MigArch::X86_64, 4096) };
    let mut authority = NoopAuthority { ticket: None, commit: true };
    let err = migrate_ticketed(&mut source, &mut target, &cfg(), &mut authority)
        .expect_err("post-commit failure must not report success");
    assert!(matches!(err, MigError::RecoveryRequired(_)));
    assert!(source.frozen(), "post-Commit failure thawed the source");
    assert_eq!(source.thaw_count, 0, "post-Commit failure entered rollback");
}

mod certified_authority_tests {
    use super::*;
    use std::collections::BTreeMap;
    use migd::certified::{AuthoritativeExport, CertifiedAuthority, CertifiedScope};
    use migd::domstate::{
        CertifiedExportSnapshot, MigratedFidState, MigratedLeaseState, MigratedQuotaState,
        MigratedReplayState, MigratedStreamState,
    };
    use port::reclaim_batch::caller_context_digest;
    use port::migration_wire::{
        RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, ReclaimSwapResult,
        RreclaimBatchHdr, TreclaimBatchHdr,
    };
    use r9_domstate::client::ServiceTransport;
    use r9_domstate::record::{
        MigrationRecord, MigrationState, ReplyStatus, ServiceCommand, ServiceReply,
        ServiceRequest,
    };

    fn snapshot() -> CertifiedExportSnapshot {
        let handle = StatefulHandle { slot_idx: 9, r#gen: 3, shard_id: 1, flags: 0, epoch: 7 };
        CertifiedExportSnapshot {
            export_id: [0xE1; 16],
            logical_session_id: [0x51; 16],
            session_version: 3,
            fids: vec![MigratedFidState {
                fd: 3,
                stateful: true,
                handle: handle.to_wire(),
                open_mode: 0x82,
                open_format: 1,
                offset: 4096,
                volatility: VolatilityClass::Leased.as_byte(),
                lease_generation: 11,
            }],
            streams: vec![MigratedStreamState {
                stream_id: 7,
                fid: 3,
                readable: true,
                writable: true,
                credit: 4096,
                committed: 8192,
            }],
            leases: vec![MigratedLeaseState { resource: 3, generation: 11, mode: 2 }],
            quota: MigratedQuotaState { byte_debt: 4096, op_debt: 8, reservation_id: [0x55; 16] },
            replay: MigratedReplayState { records: vec![b"replay".to_vec()], high_water_mark: 3 },
            deferred_tags: vec![9],
            policy_seq: 7,
            meter_generation: 9,
            caller_context_digest: [0x71; 32],
            journal_high_water_mark: 3,
            journal_backed_up_high_water_mark: 3,
            required_bytes: 4096,
            required_ops: 9,
            required_fids: 1,
            required_streams: 1,
            export_manifest_digest: [0x72; 32],
            source_capability: [0x73; 32],
            adoption_blob: b"adoption-blob".to_vec(),
        }
    }

    fn scope(snapshot: &CertifiedExportSnapshot) -> CertifiedScope {
        CertifiedScope::from_snapshot(
            snapshot,
            [1; 16],
            1,
            [2; 16],
            2,
            [0x31; 16],
            [0x33; 16],
        )
        .unwrap()
        .with_batch_nonce(99)
    }

    struct MockExport {
        snapshot: CertifiedExportSnapshot,
        quiesced: bool,
        installed: Option<MigrationRecord>,
        committed: bool,
        aborted: usize,
        reclaims: Vec<Vec<u8>>,
        reply_status: u16,
        result_handle_override: Option<StatefulHandle>,
    }

    impl MockExport {
        fn new(snapshot: CertifiedExportSnapshot) -> Self {
            Self {
                snapshot,
                quiesced: false,
                installed: None,
                committed: false,
                aborted: 0,
                reclaims: Vec::new(),
                reply_status: RECLAIM_STATUS_COMMITTED,
                result_handle_override: None,
            }
        }
    }

    impl AuthoritativeExport for MockExport {
        fn snapshot(&mut self) -> Result<CertifiedExportSnapshot, MigError> {
            Ok(self.snapshot.clone())
        }
        fn quiesce_and_fence(
            &mut self,
            _hwm: u64,
            snapshot: &CertifiedExportSnapshot,
        ) -> Result<(), MigError> {
            if snapshot != &self.snapshot {
                return Err(MigError::Source("snapshot changed".into()));
            }
            self.quiesced = true;
            Ok(())
        }
        fn install_ticket(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
            if !self.quiesced {
                return Err(MigError::Target("ticket before quiesce".into()));
            }
            self.installed = Some(ticket.clone());
            Ok(())
        }
        fn reclaim(
            &mut self,
            ticket: &MigrationRecord,
            batch_raw: &[u8],
        ) -> Result<(RreclaimBatchHdr, Vec<ReclaimSwapResult>), MigError> {
            if self.installed.as_ref() != Some(ticket) {
                return Err(MigError::Target("batch without installed ticket".into()));
            }
            self.reclaims.push(batch_raw.to_vec());
            if self.reply_status != RECLAIM_STATUS_COMMITTED {
                return Ok((
                    RreclaimBatchHdr {
                        status: self.reply_status,
                        committed_count: 0,
                        first_failed_idx: 0,
                        server_epoch: 1,
                        batch_nonce: TreclaimBatchHdr::decode(batch_raw).unwrap().batch_nonce,
                    },
                    Vec::new(),
                ));
            }
            let hdr = TreclaimBatchHdr::decode(batch_raw).unwrap();
            let entries = hdr.entry_count as usize;
            let mut results = Vec::with_capacity(entries);
            for i in 0..entries {
                let off = TreclaimBatchHdr::LEN + i * ReclaimSwapEntry::LEN;
                let entry = ReclaimSwapEntry::decode(&batch_raw[off..off + ReclaimSwapEntry::LEN]).unwrap();
                let active_handle = self.result_handle_override.unwrap_or(StatefulHandle {
                    r#gen: entry.handle.r#gen.wrapping_add(1).max(1),
                    ..entry.handle
                });
                results.push(ReclaimSwapResult {
                    fgrp_fd: entry.fgrp_fd,
                    granted_lease_mode: entry.requested_lease_mode,
                    active_handle,
                    inherited_lease_gen: entry.expected_lease_gen,
                });
            }
            Ok((
                RreclaimBatchHdr {
                    status: RECLAIM_STATUS_COMMITTED,
                    committed_count: entries as u16,
                    first_failed_idx: 0,
                    server_epoch: 1,
                    batch_nonce: hdr.batch_nonce,
                },
                results,
            ))
        }
        fn commit(&mut self, _ticket: &MigrationRecord) -> Result<(), MigError> {
            self.committed = true;
            Ok(())
        }
        fn abort(&mut self) -> Result<(), MigError> {
            self.aborted += 1;
            Ok(())
        }
    }

    enum ReplyMode {
        Ok,
        NoQuorum,
        LeaderThenOk(u16),
        DropFirstPrepare,
        DropFirstCommit,
        DropFirstAbort,
    }

    struct MockTransport {
        mode: ReplyMode,
        replies: BTreeMap<[u8; 16], (Vec<u8>, Vec<u8>)>,
        current: Option<MigrationRecord>,
        requests: Vec<(ServiceRequest, Option<u16>)>,
        hints: Vec<Option<u16>>,
        hang_after_effect: bool,
    }

    impl MockTransport {
        fn new(mode: ReplyMode) -> Self {
            Self {
                mode,
                replies: BTreeMap::new(),
                current: None,
                requests: Vec::new(),
                hints: Vec::new(),
                hang_after_effect: false,
            }
        }
    }

    impl ServiceTransport for MockTransport {
        fn call(
            &mut self,
            endpoint_hint: Option<u16>,
            request_raw: &[u8],
        ) -> Result<Vec<u8>, &'static str> {
            let request = ServiceRequest::decode(request_raw).map_err(|_| "bad request")?;
            self.requests.push((request.clone(), endpoint_hint));
            self.hints.push(endpoint_hint);
            if let Some((stored_raw, reply)) = self.replies.get(&request.request_id).cloned() {
                if stored_raw != request_raw {
                    return Ok(ServiceReply {
                        request_id: request.request_id,
                        status: ReplyStatus::Conflict,
                        current_term: 1,
                        leader: None,
                        leader_endpoint_index: None,
                        payload: b"conflict".to_vec(),
                    }
                    .encode());
                }
                return Ok(reply);
            }
            match self.mode {
                ReplyMode::NoQuorum => {
                    return Ok(ServiceReply {
                        request_id: request.request_id,
                        status: ReplyStatus::NoQuorum,
                        current_term: 1,
                        leader: None,
                        leader_endpoint_index: None,
                        payload: b"no quorum".to_vec(),
                    }
                    .encode());
                }
                ReplyMode::LeaderThenOk(idx) if endpoint_hint.is_none() => {
                    return Ok(ServiceReply {
                        request_id: request.request_id,
                        status: ReplyStatus::NotLeader,
                        current_term: 1,
                        leader: None,
                        leader_endpoint_index: Some(idx),
                        payload: Vec::new(),
                    }
                    .encode());
                }
                _ => {}
            }
            let record = match &request.command {
                ServiceCommand::MigrationPrepare { record } => {
                    if record.prepare_request_id != request.request_id || record.state != MigrationState::Prepared {
                        return Err("prepare invalid");
                    }
                    self.current = Some(record.clone());
                    record.clone()
                }
                ServiceCommand::MigrationCommit {
                    migration_id,
                    expected_session_version,
                    operation_journal_high_water_mark,
                } => {
                    let Some(mut current) = self.current.clone() else {
                        return Err("commit not found");
                    };
                    if current.migration_id != *migration_id
                        || current.expected_session_version != *expected_session_version
                        || current.operation_journal_high_water_mark > *operation_journal_high_water_mark
                    {
                        return Err("commit precondition");
                    }
                    if current.state == MigrationState::Prepared {
                        current.state = MigrationState::Committed;
                        current.commit_request_id = request.request_id;
                        current = MigrationRecord::decode(&current.encode()).map_err(|_| "commit encode")?;
                        self.current = Some(current.clone());
                    }
                    current
                }
                ServiceCommand::MigrationAbort { migration_id } => {
                    let Some(mut current) = self.current.clone() else {
                        return Err("abort not found");
                    };
                    if current.migration_id != *migration_id {
                        return Err("abort wrong migration");
                    }
                    if current.state == MigrationState::Prepared {
                        current.state = MigrationState::Aborted;
                        current.abort_request_id = request.request_id;
                        current = MigrationRecord::decode(&current.encode()).map_err(|_| "abort encode")?;
                        self.current = Some(current.clone());
                    }
                    current
                }
                _ => return Err("unsupported command"),
            };
            let reply = ServiceReply {
                request_id: request.request_id,
                status: ReplyStatus::Ok,
                current_term: 1,
                leader: None,
                leader_endpoint_index: None,
                payload: record.encode(),
            }
            .encode();
            self.replies
                .insert(request.request_id, (request_raw.to_vec(), reply.clone()));
            match self.mode {
                ReplyMode::DropFirstPrepare
                    if matches!(request.command, ServiceCommand::MigrationPrepare { .. }) =>
                {
                    self.mode = ReplyMode::Ok;
                    return Err("lost prepare reply");
                }
                ReplyMode::DropFirstCommit
                    if matches!(request.command, ServiceCommand::MigrationCommit { .. }) =>
                {
                    self.mode = ReplyMode::Ok;
                    return Err("lost commit reply");
                }
                ReplyMode::DropFirstAbort
                    if matches!(request.command, ServiceCommand::MigrationAbort { .. }) =>
                {
                    self.mode = ReplyMode::Ok;
                    return Err("lost abort reply");
                }
                _ => {}
            }
            if self.hang_after_effect {
                self.hang_after_effect = false;
                return Err("lost reply");
            }
            Ok(reply)
        }
    }

    fn authority_with(
        mode: ReplyMode,
    ) -> (CertifiedAuthority<MockTransport>, CertifiedExportSnapshot) {
        let snap = snapshot();
        let export = MockExport::new(snap.clone());
        let scope = scope(&snap);
        let authority = CertifiedAuthority::new(
            scope,
            snap.clone(),
            Box::new(export),
            MockTransport::new(mode),
            || 4242,
        )
        .unwrap();
        (authority, snap)
    }

    #[test]
    fn authenticated_scope_uses_real_fields_and_stable_request_ids() {
        let (mut authority, snap) = authority_with(ReplyMode::Ok);
        let manifest = snap.into_session_state();
        let cfg = MigrationConfig {
            export_id: snap.export_id,
            logical_session_id: snap.logical_session_id,
            session_version: snap.session_version,
            handoff_nonce: 99,
            ..MigrationConfig::default()
        };
        let ticket = authority.prepare(&manifest, &cfg).expect("prepare");
        assert_eq!(ticket.migration_id, scope(&snap).migration_id);
        assert_eq!(ticket.export_id, snap.export_id);
        assert_eq!(ticket.logical_session_id, snap.logical_session_id);
        assert_eq!(ticket.expected_session_version, snap.session_version);
        assert_eq!(ticket.caller_context_digest, snap.caller_context_digest);
        assert_eq!(ticket.fid_stream_state_digest, snap.export_manifest_digest);
        assert_eq!(ticket.issued_unix_ms, 4242);
        // The transaction client carries the authenticated generations (not
        // hardcoded 1): a second Prepare returns the same stored ticket and
        // does not issue a second request.
        let again = authority.prepare(&manifest, &cfg).expect("prepare retry");
        assert_eq!(again, ticket);
    }
    #[test]
    fn num_quorum_refusal_and_leader_redirect_are_separated() {
        let mut zero = snapshot();
        zero.source_capability = [0; 32];
        assert!(zero.validate().is_err());
        let mut empty = snapshot();
        empty.streams.clear();
        assert!(CertifiedScope::from_snapshot(
            &empty, [1; 16], 1, [2; 16], 2, [0x31; 16], [0x33; 16]
        ).is_err());

        let (mut authority, snap) = authority_with(ReplyMode::LeaderThenOk(1));
        let manifest = snap.into_session_state();
        let cfg = MigrationConfig {
            export_id: snap.export_id,
            logical_session_id: snap.logical_session_id,
            session_version: snap.session_version,
            handoff_nonce: 99,
            ..MigrationConfig::default()
        };
        let ticket = authority.prepare(&manifest, &cfg).expect("redirected prepare");
        assert_eq!(ticket.state, MigrationState::Prepared);
        assert_eq!(authority.transport().hints, vec![None, Some(1)]);

        let (mut authority, snap) = authority_with(ReplyMode::NoQuorum);
        let manifest = snap.into_session_state();
        let err = authority.prepare(&manifest, &cfg).expect_err("NoQuorum must refuse");
        assert!(matches!(err, MigError::DefiniteRefusal(_)), "unexpected error: {err}");
        assert_eq!(
            authority.abort(None, &cfg),
            AbortOutcome::RolledBack,
            "definite NoQuorum never armed the source fence; rollback is permitted"
        );
    }

    #[test]
    fn lost_prepare_reconciles_same_fixed_request_id_and_lost_commit_reconciles() {
        let (mut authority, snap) = authority_with(ReplyMode::DropFirstPrepare);
        let manifest = snap.into_session_state();
        let cfg = MigrationConfig {
            export_id: snap.export_id,
            logical_session_id: snap.logical_session_id,
            session_version: snap.session_version,
            handoff_nonce: 99,
            ..MigrationConfig::default()
        };
        let ticket = authority.prepare(&manifest, &cfg).expect("lost prepare reconciled");
        assert_eq!(ticket.state, MigrationState::Prepared);
        assert_eq!(authority.transport().requests.len(), 2);
        assert_eq!(
            authority.transport().requests[0].0.request_id,
            authority.transport().requests[1].0.request_id,
            "Prepare reconciliation reused the exact fixed request ID"
        );
        let proof = authority
            .mint_source_proof(&ticket, [1; 16], [2; 16], 99)
            .expect("mint proof");
        let entries = vec![ReclaimSwapEntry {
            fgrp_fd: 3,
            volatility: VolatilityClass::Leased,
            requested_lease_mode: 1,
            handle: StatefulHandle::from_wire(&snap.fids[0].handle).unwrap(),
            expected_lease_gen: snap.fids[0].lease_generation,
        }];
        let mut hdr = TreclaimBatchHdr {
            flags: RECLAIM_FLAG_LIVE_SWAP,
            entry_count: 1,
            batch_nonce: 99,
            src_node_id: [1; 16],
            dst_node_id: [2; 16],
            handoff_proof: [0; 32],
        };
        hdr.handoff_proof = proof;
        let (reply, results) = authority
            .reclaim(&ticket, &hdr, &entries, &proof)
            .expect("authoritative reclaim");
        assert_eq!(reply.status, RECLAIM_STATUS_COMMITTED);
        assert_eq!(results.len(), 1);
        assert_ne!(results[0].active_handle, entries[0].handle);

        // Commit reply lost after quorum effect: reconcile with the same
        // fixed request ID and do not report success through a second id.
        let (mut authority, snap) = authority_with(ReplyMode::DropFirstCommit);
        let manifest = snap.into_session_state();
        let cfg = MigrationConfig {
            export_id: snap.export_id,
            logical_session_id: snap.logical_session_id,
            session_version: snap.session_version,
            handoff_nonce: 99,
            ..MigrationConfig::default()
        };
        let ticket = authority.prepare(&manifest, &cfg).expect("prepare");
        authority.commit(&ticket).expect("lost commit reconciled");
        let commits: Vec<_> = authority
            .transport()
            .requests
            .iter()
            .filter(|(req, _)| matches!(req.command, ServiceCommand::MigrationCommit { .. }))
            .collect();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].0.request_id, commits[1].0.request_id);
        assert_eq!(authority.abort(Some(&ticket), &cfg), AbortOutcome::Committed);

        // Lost Abort reply must reconcile the same fixed request ID before
        // permitting local export rollback/thaw.
        let (mut authority, snap) = authority_with(ReplyMode::DropFirstAbort);
        let manifest = snap.into_session_state();
        let cfg = MigrationConfig {
            export_id: snap.export_id,
            logical_session_id: snap.logical_session_id,
            session_version: snap.session_version,
            handoff_nonce: 99,
            ..MigrationConfig::default()
        };
        let ticket = authority.prepare(&manifest, &cfg).expect("prepare");
        assert_eq!(authority.abort(Some(&ticket), &cfg), AbortOutcome::RolledBack);
        let aborts: Vec<_> = authority
            .transport()
            .requests
            .iter()
            .filter(|(req, _)| matches!(req.command, ServiceCommand::MigrationAbort { .. }))
            .collect();
        assert_eq!(aborts.len(), 2);
        assert_eq!(aborts[0].0.request_id, aborts[1].0.request_id);
    }

}
