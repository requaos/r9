//! Tier-0 migration failure and rollback checks.
//!
//! * `factotum` (`PROC_SEC_PRIVATE | PROC_SEC_NOSWAP`) is refused fail-closed
//!   at preflight, at the `port::proc_mig` encoders and by `migctl drain`.
//! * A revoked destination certificate aborts `Treclaim(LIVE_SWAP)` with
//!   `RECLAIM_STATUS_ABORTED_CRL`, mutates no FID, scrubs every staged frame
//!   and thaws the source.
//! * A mid-pre-copy `Trekey` drains the retiring generation before its key is
//!   retired, losing no page.
//! * `migctl drain` evacuates eligible workloads to a matching-arch healthy
//!   peer and skips `factotum`.

#![forbid(unsafe_code)]

use mig_verify::cluster::{
    Cluster, DST_CERT_SERIAL, DST_CLIENT_ID, HANDOFF_KEY, HANDOFF_NONCE, SHARED_HANDLE, SHARED_QID,
    SRC_CERT_SERIAL, SRC_CLIENT_ID, WRITER_HANDLE, WRITER_QID,
};
use mig_verify::proc_source::ProcMigrationSource;
use migctl::discovery::{
    Health, Peer, ProcessEntry, SelectorPolicy, drain_candidates, is_migratable, plan_drain,
};
use migd::engine::{MigrationConfig, MigError, SessionState};
use migd::pager_stage::{MockAeadPager, PAGE_SIZE, PageSeal, SealedPageStager};
use crypto::identity::{
    AuthorityKey, CrlFields, CrlState, Domain, IssuerId, KeyId, NodeId, RootPin, Serial,
    VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::idset64::IdSet64;
use port::migration_wire::{
    DirtyMapHeader, MigArch, MigWireError, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, ProcSnapHeader,
    RECLAIM_STATUS_ABORTED_CRL, RECLAIM_STATUS_COMMITTED, SnapFdPayload, SnapFdRecord,
    StatelessCap, VolatilityClass,
};

const FACTOTUM_FLAGS: u32 = PROC_SEC_PRIVATE | PROC_SEC_NOSWAP;

fn config() -> MigrationConfig {
    MigrationConfig {
        max_rounds: 3,
        page_threshold: 0,
        bulk_batch_max_pages: 64,
        rekey_after_packets: u32::MAX,
        handoff_key: HANDOFF_KEY,
        handoff_nonce: HANDOFF_NONCE,
        cutover_deadline_ms: 2_000,
        fail_before_commit: false,
    }
}

fn stateless_cap() -> StatelessCap {
    StatelessCap {
        qid_path: 0x51,
        qid_vers: 1,
        qid_type: 0,
        mode: 2,
        epoch: 7,
        authority_id: 0xabc,
        mac_tag: [0x42; 16],
    }
}

fn reader_fds(cluster: &mut Cluster) -> Vec<SnapFdRecord> {
    let shared_gen = cluster.seed_canonical_fids();
    vec![
        SnapFdRecord {
            fd: 0,
            open_mode: 2,
            mount_slot: 0,
            offset: 0,
            payload: SnapFdPayload::Stateful {
                handle: SHARED_HANDLE,
                lease_generation: shared_gen,
                volatility: VolatilityClass::Leased,
                chan_untrusted_wire: false,
            },
        },
        SnapFdRecord {
            fd: 1,
            open_mode: 2,
            mount_slot: 1,
            offset: 0,
            payload: SnapFdPayload::Stateless { cap: stateless_cap() },
        },
    ]
}

fn drainable_source(pid: u32) -> ProcMigrationSource {
    ProcMigrationSource::new(pid, MigArch::X86_64, 8).with_fds(vec![
        SnapFdRecord {
            fd: 0,
            open_mode: 2,
            mount_slot: 1,
            offset: 0,
            payload: SnapFdPayload::Stateless { cap: stateless_cap() },
        },
        SnapFdRecord {
            fd: 1,
            open_mode: 2,
            mount_slot: 0,
            offset: 0,
            payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 0 },
        },
    ])
}

#[test]
fn factotum_is_refused_at_preflight_and_by_proc_mig() {
    let mut cluster = Cluster::new();
    let fds = reader_fds(&mut cluster);
    let mut source = ProcMigrationSource::new(200, MigArch::X86_64, 8).with_fds(fds);
    source.sim.sec_flags = FACTOTUM_FLAGS;

    let error = cluster.migrate(&mut source, &config()).unwrap_err();
    assert!(matches!(
        error,
        MigError::NonMigratablePrivateProcess { proc_sec_flags } if proc_sec_flags == FACTOTUM_FLAGS
    ));
    assert!(!source.sim.frozen, "preflight never froze the process");
    assert_eq!(source.sim.freeze_count, 0);
    assert_eq!(source.sim.thaw_count, 0);
    assert!(!source.sim.reaped);
    assert_eq!(cluster.counters.reclaim_attempts, 0);
    assert!(
        cluster.last_target.as_ref().and_then(|target| target.sid).is_none(),
        "no target session was opened"
    );

    // The dirty encoder refuses before a byte is built.
    let dirty = port::proc_mig::ProcDirtyData {
        arch: MigArch::X86_64,
        frozen: false,
        cleared: true,
        generation: 1,
        mm_epoch: 7,
        proc_sec_flags: FACTOTUM_FLAGS,
        segments: source.sim.segments.clone(),
        dirty_vpages: Vec::new(),
    };
    assert_eq!(
        port::proc_mig::encode_proc_dirty(&dirty).unwrap_err(),
        port::proc_mig::NON_MIGRATABLE
    );

    // The snapshot encoder refuses too, even for a frozen process.
    let snap = port::proc_mig::ProcSnapData {
        arch: MigArch::X86_64,
        pid: 200,
        sec_flags: FACTOTUM_FLAGS,
        frozen: true,
        threads: vec![port::proc_mig::ProcSnapThread {
            slot: 0,
            regs: vec![0u8; 64],
            stack: vec![0u8; 64],
        }],
        fds: Vec::new(),
        ns_mounts: Vec::new(),
        ext: None,
    };
    assert_eq!(
        port::proc_mig::encode_proc_snap(&snap, &[]).unwrap_err(),
        port::proc_mig::NON_MIGRATABLE
    );
    let identity = ProcMigrationSource::new(200, MigArch::X86_64, 8).sim.identity;
    assert_eq!(
        port::proc_mig::encode_proc_snap(&snap, &identity).unwrap_err(),
        port::proc_mig::NON_MIGRATABLE
    );

    // The wire headers reject the same pair fail-closed.
    let dirty_header = DirtyMapHeader {
        arch: MigArch::X86_64,
        domain: port::migration_wire::DirtyDomain::ProcessMm,
        flags: 0,
        generation: 1,
        dirty_page_count: 0,
        roaring_byte_len: 0,
        proc_sec_flags: FACTOTUM_FLAGS,
        mm_epoch: 7,
        segment_count: 0,
        container_count: 0,
    };
    let mut buf = [0u8; DirtyMapHeader::LEN];
    assert_eq!(dirty_header.encode(&mut buf), Err(MigWireError::NonMigratablePrivateProcess));
    let snap_header = ProcSnapHeader {
        arch: MigArch::X86_64,
        proc_sec_flags: FACTOTUM_FLAGS,
        pid: 200,
        thread_count: 1,
        fd_count: 0,
        ns_mount_count: 0,
        ureg_blob_bytes: 0,
        ns_blob_bytes: 0,
    };
    let mut buf = [0u8; ProcSnapHeader::LEN];
    assert_eq!(
        snap_header.encode(&mut buf),
        Err(MigWireError::NonMigratablePrivateProcess)
    );

    // `migctl` applies the same rule before it builds a drain plan.
    assert!(!is_migratable(FACTOTUM_FLAGS));
    assert!(is_migratable(0));
    let processes = [
        ProcessEntry { pid: 100, sec_flags: 0, arch: Some("x86_64".into()) },
        ProcessEntry { pid: 200, sec_flags: FACTOTUM_FLAGS, arch: Some("x86_64".into()) },
    ];
    assert_eq!(drain_candidates(&processes, "x86_64"), vec![100]);
}

#[test]
fn revoked_destination_cert_aborts_scrubs_and_thaws_the_source() {
    let mut cluster = Cluster::new();
    let fds = reader_fds(&mut cluster);
    let mut source = ProcMigrationSource::new(4242, MigArch::X86_64, 32).with_fds(fds);
    let source_ram = source.sim.ram.clone();
    let lease_before = cluster.fossil.lease_generation(SHARED_QID);
    let reclaim_before = cluster.fossil.reclaim_generation(SHARED_QID);

    // `da01` revokes `curly`'s serial before the cutover.
    cluster.fossil.reclaim.revoke_serial(DST_CERT_SERIAL);

    let error = cluster.migrate(&mut source, &config()).unwrap_err();
    assert!(matches!(
        error,
        MigError::ReclaimAborted { status: RECLAIM_STATUS_ABORTED_CRL, first_failed_idx: 0 }
    ));
    assert_eq!(cluster.counters.reclaim_aborts, 1);
    assert_eq!(cluster.counters.reclaim_commits, 0);
    assert_eq!(cluster.counters.reclaim_entries_committed, 0);
    assert_eq!(cluster.counters.tlease_revoke_frames, 0);

    // No FID moved and no cohort interest changed.
    assert_eq!(cluster.fossil.reclaim.fid_owner(SHARED_HANDLE), Some(SRC_CLIENT_ID));
    assert!(cluster.fossil.reclaim.fid_live(SHARED_HANDLE), "the source handle still resolves");
    assert_eq!(cluster.fossil.reader_cohort(SHARED_QID), vec![SRC_CLIENT_ID, DST_CLIENT_ID]);
    assert_eq!(cluster.fossil.lease_generation(SHARED_QID), lease_before);
    assert_eq!(cluster.fossil.reclaim_generation(SHARED_QID), reclaim_before);
    assert_eq!(cluster.counters.fid_mutations_on_abort, 0);

    // The target scrubbed every staged frame.
    let target = cluster.last_target.as_ref().expect("target session");
    assert_eq!(target.status.as_ref().unwrap().state, SessionState::Aborted);
    assert_eq!(target.reclaim_status, Some(RECLAIM_STATUS_ABORTED_CRL));
    assert!(target.scrubbed_on_abort > 0, "staged pages were scrubbed");
    assert!(target.pages.is_empty(), "no staged plaintext survives");
    assert_eq!(cluster.counters.rollback_scrubs, target.scrubbed_on_abort);

    // The source was thawed intact.
    assert!(!source.sim.frozen, "FreezeRollbackGuard thawed the source");
    assert_eq!(source.sim.freeze_count, 1);
    assert_eq!(source.sim.thaw_count, 1);
    assert!(!source.sim.reaped);
    assert_eq!(source.sim.ram, source_ram, "source RAM is untouched");
}

#[test]
fn revoked_source_serial_also_aborts_without_a_fid_mutation() {
    let mut cluster = Cluster::new();
    cluster.seed_canonical_fids();
    cluster.fossil.reclaim.revoke_serial(SRC_CERT_SERIAL);
    let (batch, entries) = cluster.canonical_batch(HANDOFF_NONCE);
    let reply = cluster.treclaim(&batch, &entries).expect("Rreclaim is well formed");
    assert_eq!(reply.status, RECLAIM_STATUS_ABORTED_CRL);
    assert_eq!(reply.committed_count, 0);
    assert_eq!(cluster.fossil.reclaim.fid_owner(SHARED_HANDLE), Some(SRC_CLIENT_ID));
    assert_eq!(cluster.fossil.reclaim.fid_owner(WRITER_HANDLE), Some(SRC_CLIENT_ID));
    assert_eq!(cluster.counters.reclaim_aborts, 1);
    assert_eq!(cluster.counters.reclaim_entries_committed, 0);
    assert_eq!(cluster.counters.fid_mutations_on_abort, 0);
}

#[test]
fn trekey_drains_the_retiring_generation_before_key_retirement() {
    // A focused pager pin: generation 0 is drained and retired, generation 1
    // stays live, and every page still decrypts to its plaintext.
    let mut pager = MockAeadPager::new();
    pager.install_key(0, [1u8; 32]).unwrap();
    pager.install_key(1, [2u8; 32]).unwrap();
    let page_a = [0xA0u8; PAGE_SIZE];
    let page_b = [0xB1u8; PAGE_SIZE];
    let page_c = [0xC2u8; PAGE_SIZE];
    fn seal<'a>(
        vpage: u64,
        plaintext: &'a [u8; PAGE_SIZE],
        generation: u32,
        idx: u16,
    ) -> PageSeal<'a> {
        PageSeal {
            vpage,
            plaintext,
            session_id: 9,
            key_generation: generation,
            seq_nonce: vpage,
            pkt_page_idx: idx,
            round: 1,
        }
    }
    pager.stage_page(seal(1, &page_a, 0, 0)).unwrap();
    pager.stage_page(seal(2, &page_b, 0, 1)).unwrap();
    pager.stage_page(seal(3, &page_c, 1, 2)).unwrap();
    assert_eq!(pager.materialize_retiring_generation(0).unwrap(), 2);
    assert!(pager.key_generation_retired(0));
    assert!(!pager.key_generation_retired(1));
    assert_eq!(pager.fault_decrypt(1).unwrap(), Some(page_a));
    assert_eq!(pager.fault_decrypt(2).unwrap(), Some(page_b));
    assert_eq!(pager.fault_decrypt(3).unwrap(), Some(page_c));

    // The full engine path with a rekey after every packet loses no page.
    let mut cluster = Cluster::new();
    let fds = reader_fds(&mut cluster);
    let mut source = ProcMigrationSource::new(4242, MigArch::X86_64, 32).with_fds(fds);
    source.sim.set_mutation_rounds([1u16, 2, 3]);
    let mut cfg = config();
    cfg.rekey_after_packets = 1;
    let outcome = cluster.migrate(&mut source, &cfg).expect("rekeyed migration succeeds");
    assert!(outcome.rekeys > 0, "the mid-pre-copy Trekey ran");
    assert!(outcome.rekey_drained_pages > 0, "a retiring generation was drained");
    assert_eq!(outcome.status.decrypts, outcome.rekey_drained_pages);
    assert_eq!(outcome.reclaim_status, RECLAIM_STATUS_COMMITTED);

    let target = cluster.last_target.as_ref().expect("captured target");
    assert_eq!(target.pages.len(), 40, "every mutable page arrived");
    for vpage in 0..64u64 {
        let mutable = source.sim.segments.iter().any(|segment| {
            segment.seg_flags & port::migration_wire::SEG_FLAG_VENTI_BACKED == 0
                && vpage >= segment.base_page
                && vpage < segment.base_page + segment.page_count
        });
        if mutable {
            assert_eq!(
                target.pages.get(&vpage).cloned(),
                source.sim.ram.get(&vpage).map(|page| page.to_vec()),
                "page {vpage} survived the retirement"
            );
        } else {
            assert!(!target.pages.contains_key(&vpage));
        }
    }
}

#[test]
fn writer_swap_preserves_generation_and_dedups_the_sibling() {
    let mut cluster = Cluster::new();
    let shared_gen = cluster.seed_canonical_fids();
    let writer_before = cluster.fossil.reclaim_generation(WRITER_QID);
    let (batch, entries) = cluster.canonical_batch(HANDOFF_NONCE);
    let reply = cluster.treclaim(&batch, &entries).expect("Rreclaim is well formed");
    assert_eq!(reply.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(reply.committed_count, 2);
    assert_eq!(cluster.fossil.lease_generation(SHARED_QID), shared_gen);
    assert_eq!(cluster.fossil.reclaim_generation(WRITER_QID), writer_before);
    assert_eq!(cluster.fossil.reclaim.fid_owner(SHARED_HANDLE), Some(DST_CLIENT_ID));
    assert_eq!(cluster.fossil.reclaim.fid_owner(WRITER_HANDLE), Some(DST_CLIENT_ID));
    assert_eq!(cluster.fossil.reclaim.revokes_emitted(), 0);
    assert_eq!(cluster.fossil.reader_cohort(SHARED_QID), vec![DST_CLIENT_ID]);
}

fn drain_peer(
    node: u8,
    arch: &str,
    ram_free_mb: u64,
    serial: u64,
    health: Health,
    latency_ms: u32,
    domain: Domain,
    issuer: IssuerId,
) -> Peer {
    Peer {
        node: NodeId([node; 16]),
        domain,
        issuer,
        serial: Serial::new(serial).unwrap(),
        parent_issuer: None,
        parent_serial: None,
        req_groups: IdSet64::from_sorted_unique(&[1]).unwrap(),
        arch: arch.into(),
        ram_free_mb,
        health,
        latency_ms,
        venus: true,
        vm: true,
        revoked: false,
    }
}

#[test]
fn migctl_drain_evacuates_eligible_workloads_and_skips_factotum() {
    const NOW: u64 = 1_800_000_000;
    let seed = [0x22; 32];
    let issuer = IssuerId::new([0x11; 16]).unwrap();
    let domain = Domain::from_name("mesh");
    let pin = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id: issuer,
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
        },
    };
    let revoked = IdSet64::from_sorted_unique(&[104]).unwrap();
    let fields = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 5 };
    let crl_raw = fields.sign(&pin, &IdSet64::new(), &[(issuer, &revoked)], &seed).unwrap();
    let verified = VerifiedCrl::verify(&crl_raw, &pin, NOW - 60).unwrap();
    let mut crl = CrlState::default();
    crl.publish(verified, NOW).unwrap();
    let mut policy = SelectorPolicy::new("x86_64");
    policy.local_groups = IdSet64::from_sorted_unique(&[1]).unwrap();
    policy.set_crl(crl, NOW);
    let peers = vec![
        drain_peer(0x03, "x86_64", 4096, 103, Health::Healthy, 4, domain, issuer),
        drain_peer(0x04, "aarch64", 8192, 104, Health::Healthy, 1, domain, issuer),
        drain_peer(0x06, "x86_64", 8192, 106, Health::Dead, 0, domain, issuer),
    ];
    let processes = vec![
        ProcessEntry { pid: 100, sec_flags: 0, arch: Some("x86_64".into()) },
        ProcessEntry { pid: 200, sec_flags: FACTOTUM_FLAGS, arch: Some("x86_64".into()) },
        ProcessEntry { pid: 300, sec_flags: 0, arch: Some("aarch64".into()) },
        ProcessEntry { pid: 400, sec_flags: 0, arch: Some("x86_64".into()) },
    ];
    let plan = plan_drain(&peers, &policy, &processes, None).expect("a healthy peer exists");
    assert_eq!(plan.target.node_hex(), NodeId([0x03; 16]).to_string(), "only cpu03 is eligible");
    assert_eq!(
        plan.pids,
        vec![100, 400],
        "factotum and the foreign-arch process are skipped"
    );

    let mut cluster = Cluster::new();
    for pid in &plan.pids {
        let mut source = drainable_source(*pid);
        let outcome = cluster
            .migrate(&mut source, &config())
            .unwrap_or_else(|error| panic!("drain of pid {pid} failed: {error}"));
        assert_eq!(outcome.reclaim_status, RECLAIM_STATUS_COMMITTED);
        assert!(outcome.source_reaped);
    }
    assert_eq!(cluster.counters.ram_pages_sent, 2 * 16);
    assert_eq!(cluster.counters.tlease_revoke_frames, 0);

    let target_node = plan.target.node_hex();
    let control = migctl::control::format_drain(&target_node);
    assert_eq!(control, format!("drain target={target_node}\n"));
    let dir = std::env::temp_dir().join(format!("mig-verify-drain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp control directory");
    let lines = migctl::control::request_drain(&dir, &target_node, &plan.pids)
        .expect("write the drain request");
    let on_disk = std::fs::read_to_string(dir.join("ctl")).expect("read ctl");
    assert_eq!(on_disk, lines);
    assert!(on_disk.contains(&format!("migrate pid=100 target={target_node}")));
    assert!(on_disk.contains(&format!("migrate pid=400 target={target_node}")));
    assert!(!on_disk.contains("pid=200"), "factotum was never requested to migrate");
    let _ = std::fs::remove_dir_all(&dir);
}
