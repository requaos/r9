//! Host pins for `port::reclaim_batch`: the two-phase, revoke-free
//! `Treclaim(LIVE_SWAP)` batch swap.

use crypto::identity::{CertificateRef, Domain, IssuerId, Serial, Uid};
use ds::idset64::IdSet64;
use port::fid::{StatefulHandle, VolatilityClass};
use port::migration_wire::{
    RECLAIM_FLAG_ATOMIC_2PL, RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_ABORTED_CONFLICT,
    RECLAIM_STATUS_ABORTED_CRL, RECLAIM_STATUS_ABORTED_VALIDATION, RECLAIM_STATUS_COMMITTED,
    ReclaimSwapEntry, ReclaimSwapResult, RreclaimBatchHdr, TreclaimBatchHdr,
};
use port::reclaim_batch::{
    LeaseMode, MemoryReclaimStore, ReclaimCallerCtx, ReclaimCertificates, ReclaimStore,
    process_live_swap_batch,
};
use port::exportfs::ReclaimCrl;

const SRC: u32 = 1001;
const DST: u32 = 1002;
const PEER: u32 = 1003;
const UID: u32 = 0x5150;
const EPOCH: u16 = 9;
const SRC_NODE: [u8; 16] = [1; 16];
const DST_NODE: [u8; 16] = [2; 16];
const HANDOFF_KEY: [u8; 32] = [0xA7; 32];

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn principal(value: u32) -> Option<Uid> {
    Some(uid(u64::from(value)))
}

fn caller() -> ReclaimCallerCtx {
    ReclaimCallerCtx {
        src_client_id: SRC,
        dst_client_id: DST,
        dst_node_id: DST_NODE,
        principal_uid: principal(UID),
        src_cert_serial: 0x11,
        dst_cert_serial: 0x22,
    }
}

fn store() -> MemoryReclaimStore {
    MemoryReclaimStore::new(caller(), EPOCH)
}

fn handle(slot_idx: u16) -> StatefulHandle {
    StatefulHandle { slot_idx, r#gen: 1, shard_id: 3, flags: 0, epoch: EPOCH }
}

fn entry(
    fgrp_fd: u32,
    handle: StatefulHandle,
    volatility: VolatilityClass,
    mode: LeaseMode,
    expected_lease_gen: u64,
) -> ReclaimSwapEntry {
    ReclaimSwapEntry {
        fgrp_fd,
        volatility,
        requested_lease_mode: mode as u8,
        handle,
        expected_lease_gen,
    }
}

fn request(nonce: u64, entries: &[ReclaimSwapEntry]) -> Vec<u8> {
    let mut hdr = TreclaimBatchHdr {
        flags: RECLAIM_FLAG_LIVE_SWAP | RECLAIM_FLAG_ATOMIC_2PL,
        entry_count: entries.len() as u16,
        batch_nonce: nonce,
        src_node_id: SRC_NODE,
        dst_node_id: DST_NODE,
        handoff_proof: [0; 32],
    };
    hdr.handoff_proof = hdr.compute_handoff_proof(&HANDOFF_KEY);
    let mut raw = vec![0u8; TreclaimBatchHdr::LEN + entries.len() * ReclaimSwapEntry::LEN];
    hdr.encode(&mut raw[..TreclaimBatchHdr::LEN]).expect("the request header encodes");
    for (index, entry) in entries.iter().enumerate() {
        let offset = TreclaimBatchHdr::LEN + index * ReclaimSwapEntry::LEN;
        entry
            .encode(&mut raw[offset..offset + ReclaimSwapEntry::LEN])
            .expect("the request entry encodes");
    }
    raw
}

struct Reply {
    hdr: RreclaimBatchHdr,
    results: Vec<ReclaimSwapResult>,
}

fn reply(raw: &[u8]) -> Reply {
    let hdr = RreclaimBatchHdr::decode(raw).expect("the reply header decodes");
    assert_eq!(
        raw.len(),
        RreclaimBatchHdr::LEN + hdr.committed_count as usize * ReclaimSwapResult::LEN,
        "the reply length matches committed_count"
    );
    let mut results = Vec::new();
    for index in 0..hdr.committed_count as usize {
        let offset = RreclaimBatchHdr::LEN + index * ReclaimSwapResult::LEN;
        results.push(
            ReclaimSwapResult::decode(&raw[offset..offset + ReclaimSwapResult::LEN])
                .expect("the reply result decodes"),
        );
    }
    Reply { hdr, results }
}

#[test]
fn reclaim_live_swap_multi_fid_batch_commits_with_zero_revoke_and_unchanged_lease_gen() {
    const Q_WRITE: u64 = 0x1000;
    const Q_READ: u64 = 0x2000;
    const Q_VOLATILE: u64 = 0x3000;

    let mut store = store();
    let write = handle(10);
    let read = handle(11);
    let peer_read = handle(12);
    let volatile = handle(13);
    store.insert_leased_writer(write, Q_WRITE, SRC, principal(UID), 7);
    store.insert_leased_reader(read, Q_READ, SRC, principal(UID), 5);
    store.insert_leased_reader(peer_read, Q_READ, PEER, principal(UID ^ 1), 5);
    store.insert_volatile(volatile, Q_VOLATILE, SRC, principal(UID));

    let raw = request(
        0xAABB_CCDD,
        &[
            entry(3, write, VolatilityClass::Leased, LeaseMode::ExclusiveWrite, 7),
            entry(4, read, VolatilityClass::Leased, LeaseMode::SharedRead, 5),
            entry(5, volatile, VolatilityClass::Volatile, LeaseMode::None, 0),
        ],
    );
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));

    assert_eq!(out.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(out.hdr.committed_count, 3);
    assert_eq!(out.hdr.first_failed_idx, 0);
    assert_eq!(out.hdr.batch_nonce, 0xAABB_CCDD);
    assert_eq!(out.hdr.server_epoch, EPOCH);

    assert_eq!(out.results[0].fgrp_fd, 3);
    assert_eq!(out.results[0].granted_lease_mode, LeaseMode::ExclusiveWrite as u8);
    assert_eq!(out.results[0].inherited_lease_gen, 7, "the writer keeps its lease generation");
    assert_eq!(store.fid_owner(out.results[0].active_handle), Some(DST));
    assert!(!store.fid_live(write), "the source handle is fenced by the rotated generation");

    assert_eq!(out.results[1].fgrp_fd, 4);
    assert_eq!(out.results[1].granted_lease_mode, LeaseMode::SharedRead as u8);
    assert_eq!(out.results[1].inherited_lease_gen, 5);
    assert_eq!(store.fid_owner(out.results[1].active_handle), Some(DST));
    assert!(!store.fid_live(read));
    let sharers = store.sharers(Q_READ).expect("the read lease survives");
    assert!(sharers.contains(DST) && sharers.contains(PEER) && !sharers.contains(SRC));
    assert_eq!(store.reader_pins(Q_READ, DST), 1);
    assert_eq!(store.reader_pins(Q_READ, SRC), 0);

    assert_eq!(out.results[2].fgrp_fd, 5);
    assert_eq!(out.results[2].granted_lease_mode, LeaseMode::None as u8);
    assert_eq!(out.results[2].inherited_lease_gen, 0);
    assert_eq!(store.fid_owner(out.results[2].active_handle), Some(DST));
    assert!(!store.fid_live(volatile));

    for result in &out.results {
        assert_eq!(result.active_handle.r#gen, 2, "each slot rotates its generation once");
    }
    assert_eq!(store.revokes_emitted(), 0, "the batch emits no Tlease_revoke");
    assert_eq!(store.lease_generation(Q_WRITE), Some(7), "zero lease_generation bump");
    assert_eq!(store.lease_generation(Q_READ), Some(5), "zero lease_generation bump");
}

#[test]
fn reclaim_live_swap_pooled_duplicate_reader_cohort_keeps_cotenant_then_drops_it() {
    const Q1: u64 = 0x51;

    let mut store = store();
    let first = handle(20);
    let second = handle(21);
    let local = handle(22);
    store.insert_leased_reader(first, Q1, SRC, principal(UID), 11);
    store.insert_leased_reader(second, Q1, SRC, principal(UID), 11);
    store.insert_leased_reader(local, Q1, DST, principal(UID), 11);
    assert_eq!(store.sharers(Q1).expect("the lease exists").len(), 2);

    let raw = request(1, &[entry(7, first, VolatilityClass::Leased, LeaseMode::SharedRead, 11)]);
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));
    assert_eq!(out.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(out.results[0].inherited_lease_gen, 11);
    let sharers = store.sharers(Q1).expect("the lease exists");
    assert_eq!(sharers.len(), 2, "cpu02 already reads Q1; the cohort deduplicates");
    assert!(sharers.contains(SRC), "cpu01 still has a second open FID on Q1");
    assert!(sharers.contains(DST));
    assert_eq!(store.reader_pins(Q1, SRC), 1);
    assert_eq!(store.reader_pins(Q1, DST), 2);

    let raw = request(2, &[entry(8, second, VolatilityClass::Leased, LeaseMode::SharedRead, 11)]);
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));
    assert_eq!(out.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(out.results[0].inherited_lease_gen, 11);
    let sharers = store.sharers(Q1).expect("the lease exists");
    assert_eq!(sharers.len(), 1, "the last source FID removes cpu01 cleanly");
    assert!(sharers.contains(DST) && !sharers.contains(SRC));
    assert_eq!(store.reader_pins(Q1, SRC), 0);
    assert_eq!(store.reader_pins(Q1, DST), 3);

    assert_eq!(store.revokes_emitted(), 0);
    assert_eq!(store.lease_generation(Q1), Some(11), "zero lease_generation bump");
}

#[test]
fn reclaim_live_swap_same_batch_reader_refcount_drops_src_on_last_fid() {
    const Q: u64 = 0xB0;

    let mut store = store();
    let first = handle(60);
    let second = handle(61);
    store.insert_leased_reader(first, Q, SRC, principal(UID), 21);
    store.insert_leased_reader(second, Q, SRC, principal(UID), 21);

    let raw = request(
        9,
        &[
            entry(1, first, VolatilityClass::Leased, LeaseMode::SharedRead, 21),
            entry(2, second, VolatilityClass::Leased, LeaseMode::SharedRead, 21),
        ],
    );
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));
    assert_eq!(out.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(out.hdr.committed_count, 2);
    let sharers = store.sharers(Q).expect("the lease exists");
    assert_eq!(sharers.len(), 1, "the second migrated FID removes cpu01");
    assert!(sharers.contains(DST) && !sharers.contains(SRC));
    assert_eq!(store.reader_pins(Q, SRC), 0);
    assert_eq!(store.reader_pins(Q, DST), 2);
    assert_eq!(store.lease_generation(Q), Some(21), "zero lease_generation bump");
    assert_eq!(store.revokes_emitted(), 0);
}

fn assert_rollback(fail_index: usize) {
    let mut store = store();
    let mut handles = Vec::new();
    let mut entries = Vec::new();
    for slot in 0..5u16 {
        let qid = 0x70 + slot as u64;
        let generation = 20 + slot as u64;
        let fid = handle(30 + slot);
        store.insert_leased_reader(fid, qid, SRC, principal(UID), generation);
        handles.push(fid);
        entries.push(entry(
            10 + slot as u32,
            fid,
            VolatilityClass::Leased,
            LeaseMode::SharedRead,
            generation,
        ));
    }
    store.fence_handle(handles[fail_index]);

    let raw = request(99, &entries);
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));
    assert_eq!(out.hdr.status, RECLAIM_STATUS_ABORTED_CONFLICT);
    assert_eq!(out.hdr.committed_count, 0, "an abort commits nothing");
    assert_eq!(out.hdr.first_failed_idx, fail_index as u16);
    assert!(out.results.is_empty());

    for (slot, fid) in handles.iter().enumerate() {
        assert!(store.fid_live(*fid), "entry {slot} keeps its original handle");
        assert_eq!(store.fid_owner(*fid), Some(SRC), "entry {slot} is not rebound");
        let qid = 0x70 + slot as u64;
        assert_eq!(
            store.lease_generation(qid),
            Some(20 + slot as u64),
            "entry {slot} keeps its generation"
        );
        assert_eq!(store.reader_pins(qid, SRC), 1, "entry {slot} keeps its source pin");
        let sharers = store.sharers(qid).expect("the lease exists");
        assert!(
            sharers.contains(SRC) && !sharers.contains(DST),
            "entry {slot} cohort is untouched"
        );
    }
    assert_eq!(store.revokes_emitted(), 0);
}

#[test]
fn reclaim_live_swap_atomic_rollback_mutates_zero_fids_when_entry_fails() {
    assert_rollback(3);
    assert_rollback(4);
}

#[test]
fn reclaim_live_swap_rejects_tampered_handoff_proof() {
    const Q: u64 = 0x90;

    let mut store = store();
    let fid = handle(40);
    store.insert_leased_reader(fid, Q, SRC, principal(UID), 33);

    let mut raw = request(7, &[entry(1, fid, VolatilityClass::Leased, LeaseMode::SharedRead, 33)]);
    raw[TreclaimBatchHdr::LEN - 1] ^= 0x01;
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));

    assert_eq!(out.hdr.status, RECLAIM_STATUS_ABORTED_VALIDATION);
    assert_eq!(out.hdr.committed_count, 0);
    assert!(store.fid_live(fid));
    assert_eq!(store.fid_owner(fid), Some(SRC));
    assert_eq!(store.lease_generation(Q), Some(33));
    assert_eq!(store.revokes_emitted(), 0);
}

fn assert_crl_abort(revoke: impl FnOnce(&mut MemoryReclaimStore)) {
    const Q: u64 = 0xA0;

    let mut store = store();
    let fid = handle(50);
    store.insert_leased_reader(fid, Q, SRC, principal(UID), 44);
    for serial in 0x1000..0x1080u32 {
        store.revoke_serial(serial);
    }
    revoke(&mut store);

    let raw = request(8, &[entry(1, fid, VolatilityClass::Leased, LeaseMode::SharedRead, 44)]);
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut store));

    assert_eq!(out.hdr.status, RECLAIM_STATUS_ABORTED_CRL);
    assert_eq!(out.hdr.committed_count, 0);
    assert!(store.fid_live(fid));
    assert_eq!(store.fid_owner(fid), Some(SRC));
    assert_eq!(store.lease_generation(Q), Some(44));
    assert_eq!(store.revokes_emitted(), 0);
}

#[test]
fn reclaim_live_swap_blocks_midflight_canonical_crl_revocation() {
    assert_crl_abort(|store| store.revoke_serial(caller().dst_cert_serial));
    assert_crl_abort(|store| store.revoke_serial(caller().src_cert_serial));
    assert_crl_abort(|store| store.revoke_principal(uid(u64::from(UID))));
}

#[test]
fn reclaim_live_swap_checks_full_refs_parent_uid_and_issuer_qualified_revocation() {
    let domain = Domain::from_name("reclaim.test");
    let issuer_a = IssuerId::new([1; 16]).unwrap();
    let issuer_b = IssuerId::new([9; 16]).unwrap();
    let serial = Serial::new(0x22).unwrap();
    let certs = ReclaimCertificates {
        src_leaf: CertificateRef { domain, issuer_id: issuer_a, serial: Serial::new(0x11).unwrap() },
        src_parent: Some(CertificateRef {
            domain,
            issuer_id: issuer_a,
            serial: Serial::new(0x33).unwrap(),
        }),
        dst_leaf: CertificateRef { domain, issuer_id: issuer_b, serial },
        dst_parent: None,
    };
    const Q: u64 = 0xB0;
    let raw_for = |store: &mut MemoryReclaimStore| {
        let fid = handle(70);
        store.insert_leased_reader(fid, Q, SRC, principal(UID), 55);
        request(11, &[entry(1, fid, VolatilityClass::Leased, LeaseMode::SharedRead, 55)])
    };
    // Same serial under a different issuer is independent: still commits.
    let mut mem = store();
    mem.set_certificates(certs);
    let raw = raw_for(&mut mem);
    mem.revoke_certificate(CertificateRef { domain, issuer_id: issuer_a, serial });
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut mem));
    assert_eq!(out.hdr.status, RECLAIM_STATUS_COMMITTED);
    assert!(!mem.fid_live(handle(70)));

    for revoked in [
        certs.dst_leaf,
        certs.src_leaf,
        certs.src_parent.unwrap(),
    ] {
        let mut mem = store();
        mem.set_certificates(certs);
        let raw = raw_for(&mut mem);
        mem.revoke_certificate(revoked);
        let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut mem));
        assert_eq!(out.hdr.status, RECLAIM_STATUS_ABORTED_CRL, "revoked {revoked:?}");
        assert!(mem.fid_live(handle(70)));
    }

    let mut mem = store();
    mem.set_certificates(certs);
    let raw = raw_for(&mut mem);
    mem.revoke_principal(uid(u64::from(UID)));
    let out = reply(&process_live_swap_batch(&raw, &HANDOFF_KEY, &mut mem));
    assert_eq!(out.hdr.status, RECLAIM_STATUS_ABORTED_CRL);
}

#[test]
fn reclaim_rejects_old_crl_magic_and_missing_or_stale_canonical_crl() {
    use crypto::identity::{AuthorityKey, CrlFields, KeyId, RootPin, VerifiedCrl};
    use crypto::key::{DalekEd25519, Ed25519Signer};
    let seed = [0x33u8; 32];
    let pin = RootPin {
        domain: Domain::from_name("reclaim.test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
        },
    };
    let bytes = CrlFields { seq: 1, min_valid_epoch: 0, current_epoch: 1 }
        .sign(&pin, &IdSet64::new(), &[], &seed)
        .unwrap();
    let mut old = bytes.clone();
    old[..8].copy_from_slice(b"R9CRL002");
    assert!(VerifiedCrl::verify(&old, &pin, 100).is_err());
    assert!(ReclaimCrl::new(pin, &old, 100, 100).is_err());
    let stale = ReclaimCrl::new(pin, &bytes, 100, 100 + 3 * 86_400).unwrap();
    assert!(stale.fresh().is_err());
    let fresh = ReclaimCrl::new(pin, &bytes, 100, 100).unwrap();
    assert!(fresh.fresh().is_ok());
}
