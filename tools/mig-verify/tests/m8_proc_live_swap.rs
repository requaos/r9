//! Tier-0 proof for the M8-C1/M8-C4 process scenarios: an actively mutating
//! multi-threaded `RFMEM` process live-migrates across three pre-copy rounds
//! and a frozen final delta, then hands its pooled FIDs over through the real
//! `Treclaim(LIVE_SWAP)` engine with zero revokes and no lease generation
//! movement.

#![forbid(unsafe_code)]

use crypto::mac::blake3_hash;
use mig_verify::cluster::{
    Cluster, DST_CLIENT_ID, HANDOFF_KEY, HANDOFF_NONCE, SHARED_HANDLE, SHARED_QID, SRC_CLIENT_ID,
};
use mig_verify::proc_source::ProcMigrationSource;
use mig_verify::proc_wire::{canonical_mounts, decode_snapshot};
use migd::engine::{MigrationConfig, SessionState};
use port::fid::{StatefulHandle, VolatilityClass};
use port::migration_wire::{
    RECLAIM_STATUS_COMMITTED, SEG_FLAG_VENTI_BACKED, SnapFdPayload, SnapFdRecord, StatelessCap,
};

const SECOND_QID: u64 = 0x0000_0001_0000_0102;
const SECOND_HANDLE: StatefulHandle =
    StatefulHandle { slot_idx: 12, r#gen: 4, shard_id: 1, flags: 0, epoch: 7 };

fn config() -> MigrationConfig {
    MigrationConfig {
        max_rounds: 3,
        page_threshold: 0,
        bulk_batch_max_pages: 64,
        rekey_after_packets: u32::MAX,
        cutover_deadline_ms: 2_000,
        handoff_key: HANDOFF_KEY,
        handoff_nonce: HANDOFF_NONCE,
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

fn fixture() -> (Cluster, ProcMigrationSource, Vec<SnapFdRecord>) {
    let mut cluster = Cluster::new();
    let shared_gen = cluster.seed_canonical_fids();
    let second_gen = cluster.fossil.seed_reader(SECOND_HANDLE, SECOND_QID, SRC_CLIENT_ID, 1_000);
    assert_eq!(shared_gen, second_gen, "a fresh shared lease starts at generation 1");

    let fds = vec![
        SnapFdRecord {
            fd: 0,
            open_mode: 2,
            mount_slot: 0,
            offset: 4096,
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
            mount_slot: 0,
            offset: 0,
            payload: SnapFdPayload::Stateful {
                handle: SECOND_HANDLE,
                lease_generation: second_gen,
                volatility: VolatilityClass::Leased,
                chan_untrusted_wire: false,
            },
        },
        SnapFdRecord {
            fd: 2,
            open_mode: 2,
            mount_slot: 1,
            offset: 0,
            payload: SnapFdPayload::Stateless { cap: stateless_cap() },
        },
        SnapFdRecord {
            fd: 3,
            open_mode: 2,
            mount_slot: 0,
            offset: 0,
            payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 0 },
        },
    ];

    let mut source = ProcMigrationSource::new(4242, port::migration_wire::MigArch::X86_64, 32)
        .with_fds(fds.clone());
    source.sim.set_mutation_rounds([1u16, 2, 3]);
    (cluster, source, fds)
}

#[test]
fn multi_threaded_process_migrates_with_pooled_revoke_free_live_swap() {
    let (mut cluster, mut source, _fds) = fixture();
    cluster.account_immutable_segments(&source.sim.segments);
    cluster.watch_lease(SHARED_QID);

    let generation_before = cluster.fossil.lease_generation(SHARED_QID);
    let reclaim_generation_before = cluster.fossil.reclaim_generation(SHARED_QID);
    assert_eq!(cluster.fossil.reader_cohort(SHARED_QID), vec![SRC_CLIENT_ID, DST_CLIENT_ID]);

    let outcome = cluster.migrate(&mut source, &config()).expect("migration succeeds");
    cluster.settle_lease(SHARED_QID);

    // Three pre-copy rounds plus the frozen final delta.
    assert_eq!(outcome.rounds, 3, "three pre-copy rounds ran");
    assert_eq!(outcome.status.state, SessionState::Committed);
    assert!(outcome.source_reaped, "the source husk was reaped");
    assert_eq!(outcome.revokes, 0, "the source emitted no revokes");

    // Overwrite coalescing: superseded tickets are scrubbed without a decrypt.
    assert_eq!(outcome.status.overwritten_pages, 32, "16 hot pages overwritten twice");
    assert_eq!(outcome.status.decrypts, 0, "no superseded ciphertext was decrypted");
    assert_eq!(outcome.status.staged_pages, 40, "40 unique mutable pages staged");
    assert_eq!(outcome.status.scrubs, 32, "each superseded frame was zeroized");

    // Venti-backed text is elided before the wire exists.
    let mut text_bytes = Vec::new();
    for vpage in 0..4u64 {
        text_bytes.extend_from_slice(&source.sim.ram[&vpage]);
    }
    let text_score = blake3_hash(&text_bytes);
    assert_eq!(
        source.sim.segments[0].seg_flags & SEG_FLAG_VENTI_BACKED,
        SEG_FLAG_VENTI_BACKED
    );
    assert_eq!(source.sim.segments[0].backing_score, text_score);
    assert_eq!(source.venti_text_bytes(), 4 * 4096);
    assert_eq!(cluster.counters.venti_skipped_pages, 4);
    assert_eq!(cluster.counters.venti_skipped_bytes, 16_384);
    let stored = cluster.venti.put(&text_bytes);
    assert_eq!(stored.0, text_score);
    assert_eq!(cluster.venti.get(&stored), text_bytes, "venti01 holds the text blob");
    assert_eq!(cluster.venti.blocks_put, 1);
    assert_eq!(cluster.venti.bytes_put, text_bytes.len() as u64);

    // The shared Fossil verified the keyed handoff and committed both FIDs.
    assert_eq!(outcome.reclaim_status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(outcome.handoff_entries, 2);
    let target = cluster.last_target.as_ref().expect("captured target");
    assert_eq!(target.committed_entries, 2);
    assert_eq!(cluster.counters.reclaim_commits, 1);
    assert_eq!(cluster.counters.reclaim_entries_committed, 2);
    assert_eq!(cluster.counters.handoff_proofs_verified, 1);

    // Zero revokes and zero generation movement, in both authorities.
    assert_eq!(cluster.counters.tlease_revoke_frames, 0);
    assert_eq!(cluster.counters.lease_generation_delta, 0);
    assert_eq!(cluster.counters.lease_generation_before, generation_before);
    assert_eq!(cluster.fossil.lease_generation(SHARED_QID), generation_before);
    assert_eq!(cluster.fossil.reclaim_generation(SHARED_QID), reclaim_generation_before);
    assert_eq!(cluster.fossil.reclaim.revokes_emitted(), 0);

    // The sibling tenant already pooled on cpu02 deduplicates instead of
    // gaining a second interest.
    assert_eq!(
        cluster.fossil.reader_cohort(SHARED_QID),
        vec![DST_CLIENT_ID],
        "src removed, destination interest deduplicated against the sibling"
    );
    assert_eq!(cluster.fossil.reclaim.sharers(SHARED_QID).unwrap().len(), 1);
    assert_eq!(cluster.fossil.reader_cohort(SECOND_QID), vec![DST_CLIENT_ID]);
    assert_eq!(cluster.fossil.reclaim.fid_owner(SHARED_HANDLE), Some(DST_CLIENT_ID));
    assert_eq!(cluster.fossil.reclaim.fid_owner(SECOND_HANDLE), Some(DST_CLIENT_ID));
    assert!(!cluster.fossil.reclaim.fid_live(SHARED_HANDLE), "the old handle is fenced");
    assert!(!cluster.fossil.reclaim.fid_live(SECOND_HANDLE));

    // The pinned file is untouched and still readable through fossil01.
    assert_eq!(cluster.fossil.read_shared(), b"Confidential_AB_spec_v1\n");
}

#[test]
fn target_memory_fds_and_registers_match_the_source_byte_for_byte() {
    let (mut cluster, mut source, fds) = fixture();
    cluster.account_immutable_segments(&source.sim.segments);
    let outcome = cluster.migrate(&mut source, &config()).expect("migration succeeds");
    assert_eq!(outcome.reclaim_status, RECLAIM_STATUS_COMMITTED);

    let target = cluster.last_target.as_ref().expect("captured target");
    let snapshot = target.snapshot.as_ref().expect("destination snapshot");

    // Every mutable page is byte-identical; no immutable or unmapped page crossed.
    let is_mutable = |vpage: u64| {
        source.sim.segments.iter().any(|segment| {
            segment.seg_flags & SEG_FLAG_VENTI_BACKED == 0
                && vpage >= segment.base_page
                && vpage < segment.base_page + segment.page_count
        })
    };
    let staged: Vec<u64> = target.pages.keys().copied().collect();
    assert_eq!(staged.len(), 40);
    for vpage in 0..64u64 {
        match source.sim.ram.get(&vpage) {
            Some(expected) if is_mutable(vpage) => {
                assert_eq!(
                    target.pages.get(&vpage),
                    Some(&expected.to_vec()),
                    "page {vpage} matches the source"
                );
            }
            _ => assert!(
                !target.pages.contains_key(&vpage),
                "page {vpage} is immutable or unmapped and never staged"
            ),
        }
    }

    // FDs survive the canonical R9PSNAP\0 encoding with its R9LOGIN\0 identity exactly.
    assert_eq!(snapshot.fds, fds);
    assert_eq!(snapshot.header.fd_count, 4);
    assert_eq!(snapshot.header.thread_count, 2);
    assert_eq!(snapshot.identity, source.sim.identity);
    assert!(snapshot.identity.starts_with(b"R9LOGIN\0"));

    // Registers and stacks survive the thread records exactly.
    for (index, (tid, regs, stack)) in source.threads.iter().enumerate() {
        let thread = &snapshot.threads[index];
        assert_eq!(thread.tid, *tid);
        assert_eq!(&thread.ureg, regs);
        assert_eq!(&thread.fpu, stack);
    }

    // The mount namespace blob decodes to the canonical mount table.
    let mut mounts = Vec::new();
    let mut at = 0usize;
    while at < snapshot.ns_blob.len() {
        let mount = port::proc_mig::NsMountEntry::decode(&snapshot.ns_blob[at..])
            .expect("mount record");
        at += mount.wire_len();
        mounts.push(mount);
    }
    assert_eq!(mounts, canonical_mounts());
    assert_eq!(snapshot.header.ns_mount_count, 2);

    // The target session and its counters are coherent.
    assert_eq!(target.status.as_ref().unwrap().staged_pages, 40);
    assert_eq!(target.staged_bytes, 72 * 4096);
    assert_eq!(cluster.counters.ram_pages_sent, 72);
    assert_eq!(cluster.counters.ram_bytes_sent, 72 * 4096);
    assert!(cluster.counters.zero_forbidden(), "0 revokes, 0 gen delta, 0 reopens");
}

#[test]
fn the_snapshot_decoder_rejects_a_truncated_thread_record() {
    let (_cluster, source, fds) = fixture();
    let bytes = port::proc_mig::encode_proc_snap(
        &port::proc_mig::ProcSnapData {
            arch: port::migration_wire::MigArch::X86_64,
            pid: source.sim.pid,
            sec_flags: 0,
            frozen: true,
            threads: source
                .threads
                .iter()
                .map(|(slot, regs, stack)| port::proc_mig::ProcSnapThread {
                    slot: *slot,
                    regs: regs.clone(),
                    stack: stack.clone(),
                })
                .collect(),
            fds,
            ns_mounts: canonical_mounts(),
            ext: None,
        },
        &source.sim.identity,
    )
    .expect("snapshot encodes");
    assert!(decode_snapshot(&bytes[..bytes.len() - 1]).is_err());
    let mut old_magic = bytes.clone();
    old_magic[..8].copy_from_slice(b"R9PSNAP1");
    assert!(decode_snapshot(&old_magic).is_err(), "R9PSNAP1 must be rejected");
    let mut old_login = bytes.clone();
    let at = bytes.len() - source.sim.identity.len();
    old_login[at..at + 8].copy_from_slice(b"R9LOGIN3");
    assert!(decode_snapshot(&old_login).is_err(), "R9LOGIN3 must be rejected");
}
