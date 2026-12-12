//! Host tests for the five-phase state machine.

use crypto::mac::blake3_hash;
use migd::engine::{MigError, MigrationConfig, SessionState, migrate};
use migd::migration_wire::{
    MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, RECLAIM_STATUS_ABORTED_CONFLICT,
};
use migd::sim::{SimProcess, SimTarget};
use migd::{MigSource, MigTarget};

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
