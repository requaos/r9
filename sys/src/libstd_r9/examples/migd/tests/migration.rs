//! Host tests for the five-phase state machine.

use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::login::{ParsedLogin, SessionId};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Serial, Subject, Uid,
};
use crypto::mac::blake3_hash;
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;
use migd::engine::{
    BeginRequest, DirtyHarvest, MigError, MigrationConfig, ProcSnapshot, SessionState,
    SessionStatus, SourceStats, ThreadUreg, migrate,
};
use migd::migration_wire::{
    DIRTY_FLAG_FROZEN_FINAL, DirtyDomain, DirtyMapHeader, DirtySegmentDesc, MigArch,
    PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, RECLAIM_STATUS_ABORTED_CONFLICT,
    RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, RreclaimBatchHdr, RoaringContainerHdr,
    RoaringContainerKind, SEG_FLAG_EXEC, SEG_FLAG_READ, SEG_FLAG_WRITE,
    SnapFdPayload, SnapFdRecord, StatefulHandle, TreclaimBatchHdr, VolatilityClass,
};
use migd::os_backend::{OsSource, RemoteTarget};
use migd::sim::{SimProcess, SimTarget};
use migd::vfs::MigFs;
use migd::{MigSource, MigTarget};
use port::proc_mig::{
    MigSegmentsLayout, NsMountEntry, ProcDirtyData, ProcSnapData, ProcSnapThread,
    encode_identified, encode_proc_dirty, encode_proc_snap,
};

fn source_bytes(source: &SimProcess, vpage: u64) -> [u8; 4096] {
    source.read_page(vpage).expect("source page")
}

fn ram_digest(source: &SimProcess) -> [u8; 32] {
    let mut flat = Vec::new();
    for (vpage, page) in &source.ram {
        flat.extend_from_slice(&vpage.to_le_bytes());
        flat.extend_from_slice(page);
    }
    blake3_hash(&flat)
}

fn text_pages(source: &SimProcess) -> Vec<u64> {
    let mut pages = Vec::new();
    for segment in &source.segments {
        if segment.seg_flags & migd::migration_wire::SEG_FLAG_VENTI_BACKED != 0 {
            pages.extend(segment.base_page..segment.base_page + segment.page_count);
        }
    }
    pages
}

#[test]
fn full_five_phase_migration_preserves_ram_and_coalesces_rounds() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 1024);
    source.set_mutation_rounds([1, 2]);
    source.install_gpu();
    source.install_vm();
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    let cfg = MigrationConfig {
        rekey_after_packets: u32::MAX,
        handoff_key: [0x77; 32],
        handoff_nonce: 99,
        ..MigrationConfig::default()
    };

    let outcome = migrate(&mut source, &mut target, &cfg).expect("migration");
    assert_eq!(outcome.rounds, 2, "two pre-copy rounds carry the hot mutator");
    assert_eq!(outcome.reclaim_status, migd::migration_wire::RECLAIM_STATUS_COMMITTED);
    assert_eq!(outcome.handoff_entries, 1, "one stateful fd crosses LIVE_SWAP");
    assert!(outcome.handoff_proof.is_some());
    assert_eq!(outcome.revokes, 0, "Treclaim(LIVE_SWAP) emits no revokes");
    assert!(outcome.source_reaped);
    assert!(!source.frozen);

    let text = text_pages(&source);
    assert_eq!(outcome.venti_skipped_pages, text.len() as u64);
    assert!(source.venti_score_valid(&source.segments[0]).unwrap());

    let status = target.session_status(outcome.sid).expect("session status");
    assert_eq!(status.state, SessionState::Committed);
    assert_eq!(status.decrypts, 0, "pre-copy overwrites never decrypt");
    assert!(
        status.overwritten_pages >= 16,
        "Round-2 hot pages replaced Round-1 tickets: {}",
        status.overwritten_pages
    );

    let non_text_pages: Vec<u64> =
        source.ram.keys().copied().filter(|v| !text.contains(v)).collect();
    assert_eq!(status.staged_pages, non_text_pages.len() as u64);
    let expected_bytes = non_text_pages.len() as u64 * 4096;
    assert_eq!(
        status.bytes_staged,
        expected_bytes + status.overwritten_pages * 4096,
        "only dirtied RAM crosses the wire; text is Venti-bound"
    );

    let session = target.session(outcome.sid).expect("session");
    assert!(session.snapshot.as_ref().unwrap().gpu.is_some());
    assert!(session.snapshot.as_ref().unwrap().vm.is_some());

    for &vpage in &text {
        assert_eq!(
            target.fault_decrypt(outcome.sid, vpage).unwrap(),
            None,
            "Venti-backed text was never staged as RAM"
        );
    }
    for &vpage in &non_text_pages {
        let got = target.fault_decrypt(outcome.sid, vpage).expect("fault").expect("staged page");
        assert_eq!(got, source_bytes(&source, vpage), "vpage {vpage} byte-for-byte");
    }
}

#[test]
fn rekey_mid_precopy_drains_every_retiring_generation_ticket() {
    let mut source = SimProcess::new(0x2222, MigArch::X86_64, 512);
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    let cfg = MigrationConfig {
        rekey_after_packets: 2,
        handoff_key: [0x31; 32],
        ..MigrationConfig::default()
    };

    let outcome = migrate(&mut source, &mut target, &cfg).expect("migration");
    assert!(outcome.rekeys >= 1, "the test forces at least one re-key");
    assert!(
        outcome.rekey_drained_pages > 0,
        "generation-0 tickets were materialized before retirement"
    );
    assert!(outcome.status.decrypts >= outcome.rekey_drained_pages);

    let text = text_pages(&source);
    let mut lost = 0u64;
    for &vpage in source.ram.keys() {
        if text.contains(&vpage) {
            continue;
        }
        match target.fault_decrypt(outcome.sid, vpage).expect("fault") {
            Some(got) => assert_eq!(got, source_bytes(&source, vpage), "vpage {vpage}"),
            None => lost += 1,
        }
    }
    assert_eq!(lost, 0, "retiring-generation drain loses no page");
    assert!(source.reaped);
}

#[test]
fn aborted_reclaim_rolls_back_and_thaws_the_source() {
    let mut source = SimProcess::new(0x3333, MigArch::X86_64, 1024);
    let before = ram_digest(&source);
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    target.reclaim_override = Some(RECLAIM_STATUS_ABORTED_CONFLICT);
    let cfg = MigrationConfig::default();

    let err = migrate(&mut source, &mut target, &cfg).expect_err("reclaim must abort");
    match err {
        MigError::ReclaimAborted { status, .. } => {
            assert_eq!(status, RECLAIM_STATUS_ABORTED_CONFLICT)
        }
        other => panic!("unexpected error: {other}"),
    }

    assert!(!source.frozen, "source is thawed");
    assert_eq!(source.thaw_count, 1);
    assert_eq!(source.freeze_count, 1);
    assert!(!source.reaped, "the source process never dies");
    assert_eq!(ram_digest(&source), before);

    let status = target.session_status(1).expect("session");
    assert_eq!(status.state, SessionState::Aborted);
    assert_eq!(status.live_frames, 0, "every staged frame was drained");
    assert_eq!(status.target_pid, 0);
    assert!(
        status.scrubs >= status.staged_pages,
        "abort scrubs all staged ciphertext: {} scrubs / {} pages",
        status.scrubs,
        status.staged_pages
    );
    let session = target.session(1).expect("session");
    assert!(session.abort_reason.as_deref().unwrap().contains("Treclaim aborted"));
}

#[test]
fn factotum_private_noswap_is_rejected_at_preflight() {
    let mut source = SimProcess::new(0x4444, MigArch::X86_64, 64);
    source.sec_flags = PROC_SEC_PRIVATE | PROC_SEC_NOSWAP;
    let mut target = SimTarget::new(MigArch::X86_64, 4096);

    let err = migrate(&mut source, &mut target, &MigrationConfig::default())
        .expect_err("factotum must not migrate");
    match err {
        MigError::NonMigratablePrivateProcess { proc_sec_flags } => {
            assert_eq!(proc_sec_flags, PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(target.sessions.is_empty(), "no target session was opened");
    assert!(!source.dirty_log_enabled());
    assert_eq!(source.freeze_count, 0);
    assert!(!source.frozen);
}

#[test]
fn snapshot_failure_rolls_back_before_cutover_commit() {
    let mut source = SimProcess::new(0x5555, MigArch::X86_64, 256);
    let before = ram_digest(&source);
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    target.reject_snapshot = true;
    let err = migrate(&mut source, &mut target, &MigrationConfig::default())
        .expect_err("snapshot install refused");
    assert!(matches!(err, MigError::Target(_)));
    assert_eq!(source.thaw_count, 1);
    assert!(!source.reaped);
    assert_eq!(ram_digest(&source), before);
    let status = target.session_status(1).expect("session");
    assert_eq!(status.state, SessionState::Aborted);
    assert_eq!(status.live_frames, 0);
}

fn login_block() -> Vec<u8> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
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
    let mut sid = [0u8; 16];
    sid[12..16].copy_from_slice(&n.to_le_bytes());
    let block = ParsedLogin::encode(&credential, SessionId(sid), domain, &groups).unwrap();
    port::principal::bind_migrated(100_000 + u64::from(n), &block).unwrap();
    block
}

fn tempdir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("migd-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

struct RecordingTarget {
    inner: SimTarget,
    segments: Vec<(u32, Vec<u8>)>,
    raw_snapshots: Vec<(u32, Vec<u8>)>,
    validated_state: Option<migd::domstate::MigratedSessionState>,
    activated_state: Option<migd::domstate::MigratedSessionState>,
}

impl RecordingTarget {
    fn new(arch: MigArch, free_ram_mb: u64) -> Self {
        Self {
            inner: SimTarget::new(arch, free_ram_mb),
            segments: Vec::new(),
            raw_snapshots: Vec::new(),
            validated_state: None,
            activated_state: None,
        }
    }
}

impl MigTarget for RecordingTarget {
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
    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        generation: u32,
    ) -> Result<usize, MigError> {
        self.inner.materialize_retiring_generation(sid, generation)
    }
    fn install_snapshot(
        &mut self,
        sid: u32,
        snapshot: &ProcSnapshot,
    ) -> Result<(), MigError> {
        self.inner.install_snapshot(sid, snapshot)
    }
    fn install_segments(&mut self, sid: u32, bytes: &[u8]) -> Result<(), MigError> {
        self.segments.push((sid, bytes.to_vec()));
        Ok(())
    }
    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> {
        self.raw_snapshots.push((sid, raw.to_vec()));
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
        sid: u32,
        state: &migd::domstate::MigratedSessionState,
        _results: &[migd::migration_wire::ReclaimSwapResult],
    ) -> Result<(), MigError> {
        if let Some(session) = self.inner.sessions.get_mut(&sid) {
            session.reclaim_status = RECLAIM_STATUS_COMMITTED;
            session.committed_entries = state.required_fids() as u16;
            session.last_proof = Some([0x5a; 32]);
        }
        self.validated_state = Some(state.clone());
        Ok(())
    }
    fn activate_migration_state(
        &mut self,
        _sid: u32,
        state: &migd::domstate::MigratedSessionState,
    ) -> Result<(), MigError> {
        self.activated_state = Some(state.clone());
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

fn test_page(vpage: u64) -> [u8; 4096] {
    let mut page = [0u8; 4096];
    for (i, byte) in page.iter_mut().enumerate() {
        *byte = ((vpage.wrapping_mul(29).wrapping_add(i as u64)) & 0xff) as u8;
    }
    page
}

fn stateful_fd() -> SnapFdRecord {
    SnapFdRecord {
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
    }
}

struct TestSource {
    pid: u32,
    arch: MigArch,
    sec_flags: u32,
    mm_epoch: u64,
    node_id: [u8; 16],
    segments: Vec<DirtySegmentDesc>,
    segments_wire: Vec<u8>,
    pages: BTreeMap<u64, [u8; 4096]>,
    dirty_log: bool,
    frozen: bool,
    thaw_count: u64,
    freeze_count: u64,
    reaped: bool,
    generation: u32,
    round1_dirty: Vec<u64>,
    parsed_snapshot: ProcSnapshot,
    raw_snapshot: Vec<u8>,
}

impl TestSource {
    fn new() -> Self {
        let arch = MigArch::X86_64;
        let segments = vec![
            DirtySegmentDesc {
                base_page: 0,
                page_count: 2,
                seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC,
                volatility: VolatilityClass::Immutable,
                backing_score: [0u8; 32],
            },
            DirtySegmentDesc {
                base_page: 8,
                page_count: 2,
                seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                volatility: VolatilityClass::Leased,
                backing_score: [0u8; 32],
            },
        ];
        let layout = MigSegmentsLayout {
            segments: segments.clone(),
            heap: (8 << 12, 10 << 12),
            stack: (8 << 12, 10 << 12),
            tos: (8 << 12, 10 << 12),
            entry: 0x1000,
        };
        let segments_wire = layout.to_bytes().unwrap();
        let mut pages = BTreeMap::new();
        for vpage in [0u64, 1, 8, 9] {
            pages.insert(vpage, test_page(vpage));
        }
        let fd = stateful_fd();
        let mount = NsMountEntry {
            mount_slot: 1,
            flags: 0,
            spec: b"/n/local".to_vec(),
            mount_point: b"/n".to_vec(),
        };
        let data = ProcSnapData {
            arch,
            pid: 0x1234,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![0x11; 64], stack: vec![0x22; 16] }],
            fds: vec![fd],
            ns_mounts: vec![mount.clone()],
            ext: None,
        };
        let block = login_block();
        let principal = ParsedLogin::decode(&block).unwrap().login;
        let raw_snapshot = encode_identified(&data, principal).unwrap();
        let mut ns_blob = Vec::new();
        mount.encode(&mut ns_blob).unwrap();
        let thread = &data.threads[0];
        let header = migd::migration_wire::ProcSnapHeader {
            arch,
            proc_sec_flags: 0,
            pid: data.pid,
            thread_count: 1,
            fd_count: 1,
            ns_mount_count: 1,
            ureg_blob_bytes: thread.wire_len() as u32,
            ns_blob_bytes: ns_blob.len() as u32,
        };
        let parsed_snapshot = ProcSnapshot {
            header,
            threads: vec![ThreadUreg {
                tid: thread.slot,
                ureg: thread.regs.clone(),
                fpu: thread.stack.clone(),
            }],
            fds: vec![fd],
            ns_blob,
            gpu: None,
            vm: None,
            identity: block,
        };
        Self {
            pid: 0x1234,
            arch,
            sec_flags: 0,
            mm_epoch: 7,
            node_id: [1u8; 16],
            segments,
            segments_wire,
            pages,
            dirty_log: false,
            frozen: false,
            thaw_count: 0,
            freeze_count: 0,
            reaped: false,
            generation: 0,
            round1_dirty: vec![8, 9],
            parsed_snapshot,
            raw_snapshot,
        }
    }
}

impl MigSource for TestSource {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn arch(&self) -> MigArch {
        self.arch
    }
    fn sec_flags(&self) -> u32 {
        self.sec_flags
    }
    fn mm_epoch(&self) -> u64 {
        self.mm_epoch
    }
    fn node_id(&self) -> [u8; 16] {
        self.node_id
    }
    fn ram_pages(&self) -> u64 {
        self.pages.len() as u64
    }
    fn segments(&self) -> &[DirtySegmentDesc] {
        &self.segments
    }
    fn segments_wire(&self) -> Result<Vec<u8>, MigError> {
        Ok(self.segments_wire.clone())
    }
    fn dirty_log_enabled(&self) -> bool {
        self.dirty_log
    }
    fn frozen(&self) -> bool {
        self.frozen
    }
    fn enable_dirty_log(&mut self) -> Result<(), MigError> {
        self.dirty_log = true;
        Ok(())
    }
    fn harvest_dirty(&mut self, round: u16, frozen_final: bool) -> Result<DirtyHarvest, MigError> {
        if !self.dirty_log {
            return Err(MigError::Source("dirty log is not enabled".into()));
        }
        if frozen_final != self.frozen {
            return Err(MigError::Source("final dirty harvest must follow freeze".into()));
        }
        let dirty_vpages: Vec<u64> =
            if frozen_final { Vec::new() } else { self.round1_dirty.clone() };
        let header = DirtyMapHeader {
            arch: self.arch,
            domain: DirtyDomain::ProcessMm,
            flags: if frozen_final { DIRTY_FLAG_FROZEN_FINAL } else { 0 },
            generation: round as u32,
            dirty_page_count: dirty_vpages.len() as u64,
            roaring_byte_len: 0,
            proc_sec_flags: self.sec_flags,
            mm_epoch: self.mm_epoch,
            segment_count: self.segments.len() as u16,
            container_count: 0,
        };
        Ok(DirtyHarvest { header, segments: self.segments.clone(), dirty_vpages })
    }
    fn read_page(&self, vpage: u64) -> Result<[u8; 4096], MigError> {
        self.pages
            .get(&vpage)
            .copied()
            .ok_or_else(|| MigError::Source(format!("no page {vpage}")))
    }
    fn venti_score_valid(&self, _segment: &DirtySegmentDesc) -> Result<bool, MigError> {
        Ok(true)
    }
    fn freeze(&mut self) -> Result<(), MigError> {
        self.frozen = true;
        self.freeze_count += 1;
        Ok(())
    }
    fn thaw(&mut self) -> Result<(), MigError> {
        self.frozen = false;
        self.dirty_log = false;
        self.thaw_count += 1;
        Ok(())
    }
    fn snapshot(&mut self) -> Result<ProcSnapshot, MigError> {
        if !self.frozen {
            return Err(MigError::Source("snapshot requires frozen".into()));
        }
        Ok(self.parsed_snapshot.clone())
    }
    fn snapshot_raw(&mut self) -> Result<Option<Vec<u8>>, MigError> {
        Ok(Some(self.raw_snapshot.clone()))
    }
    fn lane_key(&self, generation: u32) -> Result<[u8; 32], MigError> {
        Ok([(generation as u8).wrapping_add(1); 32])
    }
    fn advance_lane_generation(&mut self) -> Result<u32, MigError> {
        self.generation = self.generation.saturating_add(1);
        Ok(self.generation)
    }
    fn commit_and_reap(&mut self) -> Result<(), MigError> {
        if !self.frozen {
            return Err(MigError::Source("source husk is not frozen".into()));
        }
        self.reaped = true;
        self.frozen = false;
        Ok(())
    }
    fn source_stats(&self) -> SourceStats {
        SourceStats {
            revokes: 0,
            freezes: self.freeze_count,
            thaws: self.thaw_count,
            lane_generation: self.generation,
        }
    }
    fn migration_streams(&self) -> Vec<migd::domstate::MigratedStreamState> {
        vec![migd::domstate::MigratedStreamState {
            stream_id: 7,
            fid: 3,
            readable: true,
            writable: true,
            credit: 4096,
            committed: 8192,
        }]
    }
    fn migration_leases(&self, snapshot: &ProcSnapshot) -> Vec<migd::domstate::MigratedLeaseState> {
        snapshot
            .fds
            .iter()
            .filter_map(|record| match &record.payload {
                SnapFdPayload::Stateful { lease_generation, .. } => Some(
                    migd::domstate::MigratedLeaseState {
                        resource: record.fd,
                        generation: *lease_generation,
                        mode: 2,
                    },
                ),
                _ => None,
            })
            .collect()
    }
    fn migration_quota(&self) -> migd::domstate::MigratedQuotaState {
        migd::domstate::MigratedQuotaState {
            byte_debt: 4096,
            op_debt: 8,
            reservation_id: [0x55; 16],
        }
    }
    fn migration_replay(&self) -> migd::domstate::MigratedReplayState {
        migd::domstate::MigratedReplayState {
            records: vec![b"replay-record".to_vec()],
            high_water_mark: 3,
        }
    }
}

fn spawn_migfs(arch: MigArch, handoff_key: [u8; 32]) -> (String, thread::JoinHandle<MigFs<RecordingTarget>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr").to_string();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut fs = MigFs::new(RecordingTarget::new(arch, 4096));
        fs.set_handoff_key(handoff_key);
        let _ = r9_9p::serve(&mut stream, &mut fs);
        fs
    });
    (addr, handle)
}

#[test]
fn round0_transfers_non_venti_read_only_text_pages() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 8);
    source.segments[0].seg_flags = SEG_FLAG_READ | SEG_FLAG_EXEC;
    source.segments[0].backing_score = [0u8; 32];
    for vpage in 0..4 {
        source.dirty.remove(&vpage);
    }
    let expected: Vec<[u8; 4096]> = (0..4).map(|v| source.read_page(v).unwrap()).collect();
    let mut target = RecordingTarget::new(MigArch::X86_64, 4096);
    let cfg = MigrationConfig::default();
    let outcome = migrate(&mut source, &mut target, &cfg).expect("migration");
    assert_eq!(target.segments.len(), 1, "segments installed before pre-copy");
    assert_eq!(target.segments[0].0, outcome.sid);
    for (vpage, expected) in expected.iter().enumerate() {
        let got = target
            .inner
            .fault_decrypt(outcome.sid, vpage as u64)
            .unwrap()
            .expect("round 0 text page staged");
        assert_eq!(&got, expected, "vpage {vpage}");
    }
}

#[test]
fn fail_before_commit_aborts_target_and_thaws_source() {
    let mut source = TestSource::new();
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    let cfg = MigrationConfig { fail_before_commit: true, ..MigrationConfig::default() };
    let err = migrate(&mut source, &mut target, &cfg).expect_err("injected rollback");
    match err {
        MigError::Target(msg) => assert_eq!(msg, "ROLLBACK-INJECTED"),
        other => panic!("unexpected error: {other}"),
    }
    assert!(!source.frozen, "source thawed");
    assert_eq!(source.thaw_count, 1);
    assert!(!source.reaped, "source not reaped");
    let status = target.session_status(1).expect("session");
    assert_eq!(status.state, SessionState::Aborted);
    assert_eq!(status.live_frames, 0);
    assert_eq!(status.target_pid, 0);
}

#[test]
fn remote_target_loopback_migrates_segments_identity_snapshot_text_pages_and_reclaims() {
    let mut source = TestSource::new();
    let cfg = MigrationConfig { handoff_key: [0x5a; 32], ..MigrationConfig::default() };
    let (addr, handle) = spawn_migfs(MigArch::X86_64, cfg.handoff_key);
    let mut remote = RemoteTarget::connect_with(&addr, MigArch::X86_64, 4096).expect("connect").with_node_id([2; 16]);
    let outcome = migrate(&mut source, &mut remote, &cfg).expect("remote migration");
    assert_eq!(outcome.target_pid, 1000);
    assert_eq!(outcome.reclaim_status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(outcome.rounds, 1);
    assert!(outcome.source_reaped);
    drop(remote);
    let mut fs = handle.join().expect("server thread");
    assert_eq!(fs.target().segments, vec![(1, source.segments_wire.clone())]);
    assert_eq!(fs.target().raw_snapshots, vec![(1, source.raw_snapshot.clone())]);
    let session = fs.target().inner.session(1).expect("session");
    let snapshot = session.snapshot.as_ref().expect("snapshot");
    assert_eq!(snapshot.threads[0].ureg, vec![0x11; 64]);
    assert_eq!(snapshot.threads[0].fpu, vec![0x22; 16]);
    assert_eq!(snapshot.fds.len(), 1);
    assert_eq!(snapshot.fds[0].fd, 3);
    let status = fs.target().session_status(1).expect("status");
    assert_eq!(status.state, SessionState::Committed);
    assert_eq!(status.target_pid, 1000);
    for vpage in [0u64, 1, 8, 9] {
        let got = fs.target_mut().fault_decrypt(1, vpage).unwrap().expect("staged page");
        assert_eq!(got, test_page(vpage), "vpage {vpage}");
    }
}

#[test]
fn remote_target_loopback_fail_before_commit_rolls_back_and_reaps() {
    let mut source = TestSource::new();
    let cfg =
        MigrationConfig { fail_before_commit: true, handoff_key: [0x5a; 32], ..MigrationConfig::default() };
    let (addr, handle) = spawn_migfs(MigArch::X86_64, cfg.handoff_key);
    let mut remote = RemoteTarget::connect_with(&addr, MigArch::X86_64, 4096).expect("connect").with_node_id([2; 16]);
    let err = migrate(&mut source, &mut remote, &cfg).expect_err("injected rollback");
    assert!(matches!(err, MigError::Target(ref m) if m == "ROLLBACK-INJECTED"));
    assert!(!source.frozen);
    assert_eq!(source.thaw_count, 1);
    assert!(!source.reaped);
    drop(remote);
    let fs = handle.join().expect("server thread");
    let status = fs.target().session_status(1).expect("status");
    assert_eq!(status.state, SessionState::Aborted);
    assert_eq!(status.live_frames, 0);
    assert_eq!(status.target_pid, 0);
    let session = fs.target().inner.session(1).expect("session");
    assert!(session.abort_reason.as_deref().unwrap_or("").contains("ROLLBACK-INJECTED"));
}

#[test]
fn remote_target_loopback_encodes_sim_process_identity_snapshot() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 8);
    let cfg = MigrationConfig::default();
    let (addr, handle) = spawn_migfs(MigArch::X86_64, cfg.handoff_key);
    let mut remote = RemoteTarget::connect_with(&addr, MigArch::X86_64, 4096).expect("connect").with_node_id([2; 16]);
    let outcome = migrate(&mut source, &mut remote, &cfg).expect("remote migration");
    assert_eq!(outcome.target_pid, 1000);
    assert_eq!(outcome.reclaim_status, RECLAIM_STATUS_COMMITTED);
    assert!(outcome.source_reaped);
    drop(remote);
    let mut fs = handle.join().expect("server thread");
    let status = fs.target().session_status(outcome.sid).expect("status");
    assert_eq!(status.state, SessionState::Committed);
    let session = fs.target().inner.session(outcome.sid).expect("session");
    let snapshot = session.snapshot.as_ref().expect("snapshot");
    assert_eq!(snapshot.fds.len(), source.fds.len());
    for vpage in [16u64, 17, 20, 32] {
        let got = fs.target_mut().fault_decrypt(outcome.sid, vpage).unwrap().expect("staged page");
        assert_eq!(got, source.read_page(vpage).unwrap(), "vpage {vpage}");
    }
}

#[test]
fn os_target_installs_into_fake_proc_and_commits() {
    use migd::os_backend::OsTarget;
    let root = tempdir("os-target");
    let pid = 321u32;
    let dir = root.join(pid.to_string());
    fs::create_dir_all(&dir).unwrap();
    fs::write(root.join("migclone"), format!("{pid}\n")).unwrap();
    for name in ["ctl", "segments", "mem", "snap"] {
        fs::write(dir.join(name), b"").unwrap();
    }
    let mut source = TestSource::new();
    let mut target = OsTarget::with_proc_root(&root, MigArch::X86_64, 4096);
    let outcome = migrate(&mut source, &mut target, &MigrationConfig::default())
        .expect("os target migration");
    assert_eq!(outcome.target_pid, pid);
    assert_eq!(outcome.status.state, SessionState::Committed);
    assert_eq!(outcome.status.target_pid, pid);
    let segments = fs::read(dir.join("segments")).unwrap();
    assert_eq!(segments, source.segments_wire);
    let snap = fs::read(dir.join("snap")).unwrap();
    assert_eq!(snap, source.raw_snapshot);
    let mem = fs::read(dir.join("mem")).unwrap();
    assert_eq!(&mem[0..4096], &test_page(0)[..]);
    assert_eq!(&mem[4096..8192], &test_page(1)[..]);
    assert_eq!(&mem[8 * 4096..9 * 4096], &test_page(8)[..]);
    assert_eq!(&mem[9 * 4096..10 * 4096], &test_page(9)[..]);
    let ctl = fs::read_to_string(dir.join("ctl")).unwrap();
    assert!(ctl.contains("commit"), "ctl: {ctl:?}");
    assert!(outcome.source_reaped);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn roaring_container_decoder_reads_array_bitmap_and_run() {
    use migd::os_backend::decode_dirty;
    let segments = vec![DirtySegmentDesc {
        base_page: 0,
        page_count: 0x3_0000,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
        volatility: VolatilityClass::Volatile,
        backing_score: [0u8; 32],
    }];
    let mut roaring = Vec::new();
    let array = RoaringContainerHdr {
        high_key: 0,
        kind: RoaringContainerKind::Array,
        cardinality_minus_one: 2,
        payload_byte_len: 6,
    };
    let mut hdr = [0u8; RoaringContainerHdr::LEN];
    array.encode(&mut hdr).unwrap();
    roaring.extend_from_slice(&hdr);
    for low in [3u16, 5, 7] {
        roaring.extend_from_slice(&low.to_le_bytes());
    }
    roaring.extend_from_slice(&[0; 2]);

    let bitmap = RoaringContainerHdr {
        high_key: 1,
        kind: RoaringContainerKind::Bitmap,
        cardinality_minus_one: 4096,
        payload_byte_len: 8192,
    };
    let mut hdr = [0u8; RoaringContainerHdr::LEN];
    bitmap.encode(&mut hdr).unwrap();
    roaring.extend_from_slice(&hdr);
    let mut bits = [0u8; 8192];
    for low in 0..=4096usize {
        bits[low >> 3] |= 1 << (low & 7);
    }
    roaring.extend_from_slice(&bits);

    let run = RoaringContainerHdr {
        high_key: 2,
        kind: RoaringContainerKind::Run,
        cardinality_minus_one: 3,
        payload_byte_len: 8,
    };
    let mut hdr = [0u8; RoaringContainerHdr::LEN];
    run.encode(&mut hdr).unwrap();
    roaring.extend_from_slice(&hdr);
    for (start, len) in [(10u16, 2u16), (100, 0)] {
        roaring.extend_from_slice(&start.to_le_bytes());
        roaring.extend_from_slice(&len.to_le_bytes());
    }

    let header = DirtyMapHeader {
        arch: MigArch::X86_64,
        domain: DirtyDomain::ProcessMm,
        flags: 0,
        generation: 4,
        dirty_page_count: 3 + 4097 + 4,
        roaring_byte_len: roaring.len() as u32,
        proc_sec_flags: 0,
        mm_epoch: 9,
        segment_count: 1,
        container_count: 3,
    };
    let mut stream = vec![0u8; DirtyMapHeader::LEN];
    header.encode(&mut stream[..DirtyMapHeader::LEN]).unwrap();
    let mut seg_bytes = [0u8; DirtySegmentDesc::LEN];
    segments[0].encode(&mut seg_bytes).unwrap();
    stream.extend_from_slice(&seg_bytes);
    stream.extend_from_slice(&roaring);

    let decoded = decode_dirty(&stream).expect("decode dirty");
    assert_eq!(decoded.header.container_count, 3);
    assert_eq!(decoded.segments, segments);
    let mut expected: Vec<u64> = vec![3, 5, 7];
    expected.extend((0u64..=4096).map(|low| (1u64 << 16) | low));
    expected.extend([(2u64 << 16) | 10, (2 << 16) | 11, (2 << 16) | 12, (2 << 16) | 100]);
    expected.sort_unstable();
    assert_eq!(decoded.dirty_vpages, expected);
}

#[test]
fn os_source_reads_fake_proc_and_thaw_disarms_dirtylog_before_thaw() {
    let root = tempdir("proc");
    let pid = 77u32;
    let dir = root.join(pid.to_string());
    fs::create_dir_all(&dir).unwrap();

    let segments = vec![DirtySegmentDesc {
        base_page: 0,
        page_count: 8,
        seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
        volatility: VolatilityClass::Volatile,
        backing_score: [0u8; 32],
    }];
    let layout = MigSegmentsLayout {
        segments: segments.clone(),
        heap: (0, 8 << 12),
        stack: (0, 0),
        tos: (0, 0),
        entry: 0x1000,
    };
    let segments_bytes = layout.to_bytes().unwrap();
    fs::write(dir.join("segments"), &segments_bytes).unwrap();

    let dirty = encode_proc_dirty(&ProcDirtyData {
        arch: MigArch::X86_64,
        frozen: false,
        cleared: true,
        generation: 1,
        mm_epoch: 7,
        proc_sec_flags: 0,
        segments: segments.clone(),
        dirty_vpages: vec![1, 2, 3],
    })
    .unwrap();
    fs::write(dir.join("dirty"), &dirty).unwrap();

    let mut mem = Vec::new();
    for vpage in 0..8u64 {
        mem.extend_from_slice(&test_page(vpage));
    }
    fs::write(dir.join("mem"), &mem).unwrap();

    let snap_block = login_block();
    let snap = encode_proc_snap(
        &ProcSnapData {
            arch: MigArch::X86_64,
            pid,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 16], stack: vec![2; 8] }],
            fds: Vec::new(),
            ns_mounts: vec![NsMountEntry {
                mount_slot: 1,
                flags: 0,
                spec: b"/n/local".to_vec(),
                mount_point: b"/n".to_vec(),
            }],
            ext: None,
        },
        &snap_block,
    )
    .unwrap();
    fs::write(dir.join("snap"), &snap).unwrap();
    fs::write(dir.join("ctl"), b"").unwrap();

    let mut source = OsSource::open_in(&root, pid).expect("open OsSource");
    assert_eq!(source.arch(), MigArch::X86_64);
    assert_eq!(source.sec_flags(), 0);
    assert_eq!(source.mm_epoch(), 7);
    assert_eq!(source.segments(), segments.as_slice());
    assert_eq!(source.ram_pages(), 8);
    assert_eq!(source.segments_wire().unwrap(), segments_bytes);
    source.enable_dirty_log().expect("dirtylog on");
    let harvest = source.harvest_dirty(1, false).expect("harvest");
    assert_eq!(harvest.dirty_vpages, vec![1, 2, 3]);
    assert_eq!(harvest.header.arch, MigArch::X86_64);
    assert_eq!(source.read_page(1).unwrap(), test_page(1));

    source.freeze().expect("freeze");
    assert!(source.frozen());
    let parsed = source.snapshot().expect("snapshot");
    assert_eq!(parsed.header.pid, pid);
    assert_eq!(parsed.threads.len(), 1);
    assert_eq!(source.snapshot_raw().unwrap().as_deref(), Some(snap.as_slice()));
    source.thaw().expect("thaw");
    assert!(!source.frozen());
    let ctl = fs::read_to_string(dir.join("ctl")).unwrap();
    let off_at = ctl.rfind("dirtylog off").expect("dirtylog off written");
    let thaw_at = ctl.rfind("thaw").expect("thaw written");
    assert!(off_at < thaw_at, "ctl log: {ctl:?}");
    assert!(ctl.contains("dirtylog on"), "ctl log: {ctl:?}");

    source.freeze().expect("freeze again");
    source.commit_and_reap().expect("reap");
    let ctl = fs::read_to_string(dir.join("ctl")).unwrap();
    assert!(ctl.trim_end().ends_with("reap"), "ctl log: {ctl:?}");
    fs::remove_dir_all(&root).ok();
}


#[test]
fn anonymous_sim_source_is_rejected() {
    let mut source = SimProcess::new(0x1234, MigArch::X86_64, 8);
    source.clear_identity();
    let mut target = SimTarget::new(MigArch::X86_64, 4096);
    let err = migrate(&mut source, &mut target, &MigrationConfig::default())
        .expect_err("anonymous capture must be refused");
    assert!(matches!(err, MigError::Source(_)), "unexpected error: {err}");
    assert!(!source.reaped);
    assert!(!source.frozen);
}

mod domstate_migration_tests {
    use super::*;
    use std::collections::BTreeMap;
    use crypto::mac::Blake3;
    use migd::domstate::{
        build_ticket, MigrationTicketInputs, MigrationTransaction, MigratedLeaseState,
        MigratedQuotaState, MigratedReplayState, MigratedSessionState, MigratedStreamState,
    };
    use migd::engine::{AbortOutcome, MigrationAuthority, MigrationConfig, migrate_ticketed};
    use r9_domstate::client::ServiceTransport;
    use r9_domstate::record::{
        Id, MigrationRecord, MigrationState, ReplyStatus, ServiceCommand, ServiceReply,
        ServiceRequest,
    };
    use migd::migration_wire::ReclaimSwapResult;

    fn test_proof(key: &[u8; 32], src: [u8; 16], dst: [u8; 16], nonce: u64) -> [u8; 32] {
        let mut hasher = Blake3::new_keyed(key);
        hasher.update(b"r9 live fid swap");
        hasher.update(&src);
        hasher.update(&dst);
        hasher.update(&nonce.to_le_bytes());
        hasher.finalize()
    }

    /// In-memory quorum service double with exact request-ID dedup, conflict
    /// detection, and an injected lost reply after effect.
    struct DedupService {
        replies: BTreeMap<Id, (Vec<u8>, ServiceReply)>,
        current: Option<MigrationRecord>,
        effects_prepare: usize,
        effects_commit: usize,
        effects_abort: usize,
        drop_next_reply: bool,
    }

    impl DedupService {
        fn new() -> Self {
            Self {
                replies: BTreeMap::new(),
                current: None,
                effects_prepare: 0,
                effects_commit: 0,
                effects_abort: 0,
                drop_next_reply: false,
            }
        }
    }

    impl ServiceTransport for DedupService {
        fn call(
            &mut self,
            _endpoint_hint: Option<u16>,
            request_raw: &[u8],
        ) -> core::result::Result<Vec<u8>, &'static str> {
            let request = ServiceRequest::decode(request_raw).map_err(|_| "bad request")?;
            if let Some((stored_raw, reply)) = self.replies.get(&request.request_id).cloned() {
                if stored_raw != request_raw {
                    let conflict = ServiceReply {
                        request_id: request.request_id,
                        status: ReplyStatus::Conflict,
                        current_term: 1,
                        leader: None,
                        leader_endpoint_index: None,
                        payload: b"conflict".to_vec(),
                    };
                    return Ok(conflict.encode());
                }
                return Ok(reply.encode());
            }
            let mut record = match &request.command {
                ServiceCommand::MigrationPrepare { record } => {
                    self.effects_prepare += 1;
                    record.clone()
                }
                ServiceCommand::MigrationCommit {
                    migration_id,
                    expected_session_version,
                    operation_journal_high_water_mark,
                } => {
                    let Some(mut current) = self.current.clone() else {
                        return Ok(ServiceReply {
                            request_id: request.request_id,
                            status: ReplyStatus::Conflict,
                            current_term: 1,
                            leader: None,
                            leader_endpoint_index: None,
                            payload: b"not found".to_vec(),
                        }
                        .encode());
                    };
                    if current.migration_id != *migration_id
                        || current.expected_session_version != *expected_session_version
                        || current.operation_journal_high_water_mark > *operation_journal_high_water_mark
                    {
                        return Ok(ServiceReply {
                            request_id: request.request_id,
                            status: ReplyStatus::Conflict,
                            current_term: 1,
                            leader: None,
                            leader_endpoint_index: None,
                            payload: b"precondition".to_vec(),
                        }
                        .encode());
                    }
                    if current.state == MigrationState::Committed {
                        current
                    } else if current.state != MigrationState::Prepared {
                        return Ok(ServiceReply {
                            request_id: request.request_id,
                            status: ReplyStatus::Conflict,
                            current_term: 1,
                            leader: None,
                            leader_endpoint_index: None,
                            payload: b"aborted".to_vec(),
                        }
                        .encode());
                    } else {
                        self.effects_commit += 1;
                        current.state = MigrationState::Committed;
                        current.commit_request_id = request.request_id;
                        MigrationRecord::decode(&current.encode()).unwrap()
                    }
                }
                ServiceCommand::MigrationAbort { migration_id } => {
                    let Some(mut current) = self.current.clone() else {
                        return Ok(ServiceReply {
                            request_id: request.request_id,
                            status: ReplyStatus::Conflict,
                            current_term: 1,
                            leader: None,
                            leader_endpoint_index: None,
                            payload: b"not found".to_vec(),
                        }
                        .encode());
                    };
                    if current.migration_id != *migration_id {
                        return Ok(ServiceReply {
                            request_id: request.request_id,
                            status: ReplyStatus::Conflict,
                            current_term: 1,
                            leader: None,
                            leader_endpoint_index: None,
                            payload: b"wrong migration".to_vec(),
                        }
                        .encode());
                    }
                    if current.state == MigrationState::Aborted {
                        current
                    } else if current.state != MigrationState::Prepared {
                        return Ok(ServiceReply {
                            request_id: request.request_id,
                            status: ReplyStatus::Conflict,
                            current_term: 1,
                            leader: None,
                            leader_endpoint_index: None,
                            payload: b"already committed".to_vec(),
                        }
                        .encode());
                    } else {
                        self.effects_abort += 1;
                        current.state = MigrationState::Aborted;
                        current.abort_request_id = request.request_id;
                        MigrationRecord::decode(&current.encode()).unwrap()
                    }
                }
                _ => return Err("unsupported test command"),
            };
            if matches!(request.command, ServiceCommand::MigrationPrepare { .. }) {
                if record.state != MigrationState::Prepared
                    || record.prepare_request_id != request.request_id
                {
                    return Ok(ServiceReply {
                        request_id: request.request_id,
                        status: ReplyStatus::Conflict,
                        current_term: 1,
                        leader: None,
                        leader_endpoint_index: None,
                        payload: b"prepare invalid".to_vec(),
                    }
                    .encode());
                }
                self.current = Some(record.clone());
            } else if matches!(
                request.command,
                ServiceCommand::MigrationCommit { .. } | ServiceCommand::MigrationAbort { .. }
            ) {
                self.current = Some(record.clone());
            }
            let reply = ServiceReply {
                request_id: request.request_id,
                status: ReplyStatus::Ok,
                current_term: 1,
                leader: None,
                leader_endpoint_index: None,
                payload: record.encode(),
            };
            self.replies
                .insert(request.request_id, (request_raw.to_vec(), reply.clone()));
            if self.drop_next_reply {
                self.drop_next_reply = false;
                return Err("lost reply");
            }
            let _ = &mut record;
            Ok(reply.encode())
        }
    }

    fn fixture_record() -> MigrationRecord {
        build_ticket(MigrationTicketInputs {
            migration_id: [0x61; 16],
            domain: [0x31; 16],
            cluster_id: [0x33; 16],
            src_node_id: [0x10; 16],
            src_node_incarnation: 1,
            dst_node_id: [0x20; 16],
            dst_node_incarnation: 2,
            export_id: [0x11; 16],
            logical_session_id: [0x12; 16],
            expected_session_version: 1,
            batch_nonce: 99,
            caller_context_digest: [0x71; 32],
            live_swap_request_fingerprint: [0x72; 32],
            fid_stream_state_digest: [0x73; 32],
            required_bytes: 4096,
            required_ops: 8,
            required_fids: 1,
            required_streams: 1,
            operation_journal_high_water_mark: 1,
            issued_unix_ms: 1000,
        })
        .unwrap()
    }

    #[test]
    fn migration_transaction_retries_return_stored_results_and_reconcile_lost_replies() {
        let record = fixture_record();
        let mut tx = MigrationTransaction::new([0x31; 16], [0x20; 16], 2, 1, 1, record);
        let mut service = DedupService::new();
        service.drop_next_reply = true;
        assert!(tx.prepare(&mut service, 1000).is_err(), "lost prepare reply fails retryably");
        assert_eq!(service.effects_prepare, 1);
        let prepared = tx.reconcile_prepare(&mut service, 1000).expect("stored prepare reply");
        assert_eq!(prepared.state, MigrationState::Prepared);
        assert_eq!(service.effects_prepare, 1, "reconciliation did not repeat Prepare");
        let again = tx.prepare(&mut service, 1000).unwrap();
        assert_eq!(again, prepared);
        assert_eq!(service.effects_prepare, 1);

        service.drop_next_reply = true;
        assert!(tx.commit(&mut service, 1000).is_err(), "lost commit reply fails retryably");
        assert_eq!(service.effects_commit, 1);
        let committed = tx.reconcile_commit(&mut service, 1000).expect("stored commit reply");
        assert_eq!(committed.state, MigrationState::Committed);
        assert_eq!(service.effects_commit, 1, "reconciliation did not repeat Commit");
        assert_eq!(tx.commit(&mut service, 1000).unwrap(), committed);
        assert_eq!(service.effects_commit, 1);
        assert!(tx.abort(&mut service, 1000).is_err(), "abort after commit is forbidden");
        assert_eq!(service.effects_abort, 0);

        let mut tx2 = MigrationTransaction::new([0x31; 16], [0x20; 16], 2, 1, 1, fixture_record());
        let mut service2 = DedupService::new();
        assert_eq!(tx2.prepare(&mut service2, 1000).unwrap().state, MigrationState::Prepared);
        service2.drop_next_reply = true;
        assert!(tx2.abort(&mut service2, 1000).is_err());
        assert_eq!(service2.effects_abort, 1);
        let aborted = tx2.abort(&mut service2, 1000).expect("stored abort reply");
        assert_eq!(aborted.state, MigrationState::Aborted);
        assert_eq!(service2.effects_abort, 1);
        assert!(tx2.commit(&mut service2, 1000).is_err(), "commit after abort is forbidden");
        assert_eq!(service2.effects_commit, 0);
    }

    struct TestAuthority {
        service: DedupService,
        tx: Option<MigrationTransaction>,
        ticket: Option<MigrationRecord>,
        events: Vec<&'static str>,
        key: [u8; 32],
    }

    impl TestAuthority {
        fn new() -> Self {
            Self {
                service: DedupService::new(),
                tx: None,
                ticket: None,
                events: Vec::new(),
                key: [0x77; 32],
            }
        }
    }

    impl MigrationAuthority for TestAuthority {
        fn prepare(
            &mut self,
            manifest: &MigratedSessionState,
            cfg: &MigrationConfig,
        ) -> Result<MigrationRecord, MigError> {
            self.events.push("prepare");
            let record = build_ticket(MigrationTicketInputs {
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
                live_swap_request_fingerprint: manifest.fid_stream_state_digest(),
                fid_stream_state_digest: manifest.fid_stream_state_digest(),
                required_bytes: manifest.required_bytes(),
                required_ops: manifest.required_ops(),
                required_fids: manifest.required_fids(),
                required_streams: manifest.required_streams(),
                operation_journal_high_water_mark: manifest.replay.high_water_mark,
                issued_unix_ms: 1000,
            })
            .map_err(|e| MigError::Target(e.into()))?;
            let mut tx = MigrationTransaction::new([0x31; 16], [2; 16], 2, 1, 1, record);
            let ticket = tx
                .prepare(&mut self.service, 1000)
                .map_err(|e| MigError::Target(e.into()))?;
            self.tx = Some(tx);
            self.ticket = Some(ticket.clone());
            Ok(ticket)
        }

        fn mint_source_proof(
            &mut self,
            _ticket: &MigrationRecord,
            src_node_id: [u8; 16],
            dst_node_id: [u8; 16],
            batch_nonce: u64,
        ) -> Result<[u8; 32], MigError> {
            if self.ticket.is_none() {
                return Err(MigError::Target("proof minted before Prepare".into()));
            }
            self.events.push("proof");
            Ok(test_proof(&self.key, src_node_id, dst_node_id, batch_nonce))
        }

        fn reclaim(
            &mut self,
            ticket: &MigrationRecord,
            batch: &TreclaimBatchHdr,
            entries: &[ReclaimSwapEntry],
            proof: &[u8; 32],
        ) -> Result<(RreclaimBatchHdr, Vec<ReclaimSwapResult>), MigError> {
            if self.ticket.is_none() || ticket.state != MigrationState::Prepared {
                return Err(MigError::Target("reclaim without prepared ticket".into()));
            }
            let expected = test_proof(
                &self.key,
                batch.src_node_id,
                batch.dst_node_id,
                batch.batch_nonce,
            );
            if *proof != expected {
                return Err(MigError::HandoffProofMismatch);
            }
            self.events.push("reclaim");
            let results = entries
                .iter()
                .map(|entry| ReclaimSwapResult {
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

        fn commit(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
            self.events.push("commit");
            let tx = self.tx.as_mut().ok_or_else(|| MigError::Target("no transaction".into()))?;
            let committed = tx
                .commit(&mut self.service, 1000)
                .map_err(|e| MigError::Target(e.into()))?;
            if committed.migration_id != ticket.migration_id
                || committed.state != MigrationState::Committed
            {
                return Err(MigError::Target("commit result mismatch".into()));
            }
            Ok(())
        }

        fn abort(&mut self, _ticket: Option<&MigrationRecord>, _cfg: &MigrationConfig) -> AbortOutcome {
            self.events.push("abort");
            if let Some(tx) = self.tx.as_mut() {
                if tx.abort(&mut self.service, 1000).is_ok() {
                    return AbortOutcome::RolledBack;
                }
            }
            AbortOutcome::Indeterminate
        }
    }

    #[test]
    fn ticketed_migration_orders_prepare_proof_commit_and_preserves_session_state_continuity() {
        let mut source = TestSource::new();
        let mut target = RecordingTarget::new(MigArch::X86_64, 4096);
        let cfg = MigrationConfig {
            export_id: [0xE1; 16],
            logical_session_id: [0x51; 16],
            session_version: 1,
            handoff_nonce: 99,
            ..MigrationConfig::default()
        };
        let mut authority = TestAuthority::new();
        let outcome = migrate_ticketed(&mut source, &mut target, &cfg, &mut authority)
            .expect("ticketed migration");
        assert_eq!(outcome.ticket_id, Some([0xB6; 16]));
        assert!(outcome.ticket_fingerprint.is_some());
        let state = target.activated_state.as_ref().expect("target activated state");
        assert_eq!(Some(state), target.validated_state.as_ref());
        assert_eq!(state.export_id, cfg.export_id);
        assert_eq!(state.logical_session_id, cfg.logical_session_id);
        assert_eq!(state.session_version, 1);
        assert_eq!(state.fids.len(), 1);
        let fid = &state.fids[0];
        assert_eq!(fid.fd, 3);
        assert_eq!(fid.open_mode, 0x82);
        assert_eq!(fid.open_format, 1);
        assert_eq!(fid.offset, 4096);
        assert_eq!(fid.lease_generation, 11);
        assert_eq!(fid.volatility, VolatilityClass::Leased.as_byte());
        assert_eq!(
            state.streams,
            vec![MigratedStreamState {
                stream_id: 7,
                fid: 3,
                readable: true,
                writable: true,
                credit: 4096,
                committed: 8192,
            }]
        );
        assert_eq!(
            state.leases,
            vec![MigratedLeaseState { resource: 3, generation: 11, mode: 2 }]
        );
        assert_eq!(
            state.quota,
            MigratedQuotaState { byte_debt: 4096, op_debt: 8, reservation_id: [0x55; 16] }
        );
        assert_eq!(
            state.replay,
            MigratedReplayState { records: vec![b"replay-record".to_vec()], high_water_mark: 3 }
        );
        assert_eq!(outcome.migrated_state_digest, Some(state.fid_stream_state_digest()));
        // Prepare strictly precedes proof minting and committed handover.
        let prepare_at = authority.events.iter().position(|e| *e == "prepare").unwrap();
        let proof_at = authority.events.iter().position(|e| *e == "proof").unwrap();
        let reclaim_at = authority.events.iter().position(|e| *e == "reclaim").unwrap();
        let commit_at = authority.events.iter().position(|e| *e == "commit").unwrap();
        assert!(prepare_at < proof_at && proof_at < reclaim_at && reclaim_at < commit_at);
        assert_eq!(authority.service.effects_prepare, 1);
        assert_eq!(authority.service.effects_commit, 1);
        assert_eq!(outcome.status.state, SessionState::Committed);
        assert!(outcome.source_reaped);

        // Pre-commit failure aborts the transaction, rolls back the target and
        // thaws only the source.
        let mut source2 = TestSource::new();
        let mut target2 = RecordingTarget::new(MigArch::X86_64, 4096);
        let mut authority2 = TestAuthority::new();
        let fail_cfg = MigrationConfig { fail_before_commit: true, ..cfg };
        let err = migrate_ticketed(&mut source2, &mut target2, &fail_cfg, &mut authority2)
            .expect_err("injected rollback");
        assert!(matches!(err, MigError::Target(_)));
        assert_eq!(authority2.service.effects_commit, 0);
        assert_eq_events_contain(&authority2.events, "abort");
        assert_eq!(target2.session_status(1).unwrap().state, SessionState::Aborted);
        assert!(!source2.frozen);
        assert_eq!(source2.thaw_count, 1);
        assert!(!source2.reaped);
    }

    fn assert_eq_events_contain(events: &[&str], expected: &str) {
        assert!(events.contains(&expected), "events {events:?} lack {expected}");
    }
}
