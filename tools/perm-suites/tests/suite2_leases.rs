//! Suite 2 (`PERM-02`): leased cache coherence, anti-splicing, and
//! per-client fencing on a pooled transport.

#![forbid(unsafe_code)]

use std::sync::Arc;

use ds::clientset::ClientSet;
use perm_suites::fixture::*;
use port::chan::msg::Msg as PortMsg;
use port::fid::VolatilityClass;
use port::lease::{LEASE_ACK_TIMEOUT_MS, LeaseError};

const PLAN_QID: u64 = 0x504c_414e;

fn client_id(uid: u64) -> u32 {
    u32::try_from(uid).expect("lease client id fits u32")
}

#[test]
fn multi_reader_leases_revoke_flush_and_coherent_reread() {
    let lab = LeaseLab::new(1_000);
    let controls = [
        Arc::new(CapturingControl::new()),
        Arc::new(CapturingControl::new()),
        Arc::new(CapturingControl::new()),
    ];
    for (index, uid) in [LARRY_UID, CURLY_UID, MOE_UID].into_iter().enumerate() {
        lab.hub.register(client_id(uid), controls[index].clone());
    }

    let mut larry = ClientCache::new(client_id(LARRY_UID));
    let mut curly = ClientCache::new(client_id(CURLY_UID));
    let mut moe = ClientCache::new(client_id(MOE_UID));

    let larry_gen = lab.hub.acquire_read(PLAN_QID, client_id(LARRY_UID), lab.now_ms()).unwrap();
    let curly_gen = lab.hub.acquire_read(PLAN_QID, client_id(CURLY_UID), lab.now_ms()).unwrap();
    let moe_gen = lab.hub.acquire_read(PLAN_QID, client_id(MOE_UID), lab.now_ms()).unwrap();
    assert_eq!((larry_gen, curly_gen, moe_gen), (1, 1, 1));

    let readers = lab.table().readers(PLAN_QID).expect("read lease record");
    match &readers {
        ClientSet::Inline { count, ids } => {
            assert_eq!(*count, 3);
            assert_eq!(
                &ids[..3],
                &[client_id(LARRY_UID), client_id(CURLY_UID), client_id(MOE_UID)]
            );
        }
        other => panic!("expected an inline three-reader ClientSet, got {} readers", other.len()),
    }
    assert!(!readers.contains(client_id(EVE_UID)), "an outsider is never a sharer");

    larry.attach_lease(PLAN_QID, larry_gen);
    curly.attach_lease(PLAN_QID, curly_gen);
    moe.attach_lease(PLAN_QID, moe_gen);
    assert_eq!(larry.cache.class(PLAN_QID), Some(VolatilityClass::Leased));

    let original = b"Plan_Alpha";
    assert_eq!(larry.read(PLAN_QID, original), original);
    assert_eq!(larry.read(PLAN_QID, original), original);
    assert_eq!(larry.wire_reads, 1, "a repeat read must not cross the wire");
    assert_eq!(curly.read(PLAN_QID, original), original);
    assert_eq!(moe.read(PLAN_QID, original), original);

    let wait = lab
        .hub
        .request_write(PLAN_QID, client_id(CURLY_UID), lab.now_ms())
        .expect("writer upgrade")
        .expect("readers need revocation");
    assert_eq!(wait.writer, client_id(CURLY_UID));

    let larry_calls = controls[0].calls();
    let curly_calls = controls[1].calls();
    let moe_calls = controls[2].calls();
    assert_eq!(larry_calls.len(), 1);
    assert_eq!(moe_calls.len(), 1);
    assert!(curly_calls.is_empty(), "the writer is never in sharers \\ {{writer}}");
    let (tag, revoke) = &larry_calls[0];
    assert!((0x8000..=0xfffe).contains(tag), "server callback tag range");
    match revoke {
        PortMsg::TleaseRevoke { qid_path, target_mode, num_blocks, block_ranges, .. } => {
            assert_eq!(*qid_path, PLAN_QID);
            assert_eq!(*target_mode, port::lease::LEASE_MODE_WRITE);
            assert_eq!(*num_blocks, 1);
            assert_eq!(block_ranges.len(), 8);
            assert_eq!(&block_ranges[0..4], &0u32.to_le_bytes());
            assert_eq!(&block_ranges[4..8], &u32::MAX.to_le_bytes());
        }
        other => panic!("expected Tlease_revoke, got {other:?}"),
    }
    let updated = b"Plan_Beta_Curly";
    curly.cache.mark_dirty(PLAN_QID, 0);
    assert_eq!(curly.cache.dirty_blocks(PLAN_QID), 1, "the writer has a dirty block to flush");
    assert!(!lab.hub.on_revoke_ack(PLAN_QID, client_id(LARRY_UID)).expect("larry ack"));
    assert!(lab.hub.on_revoke_ack(PLAN_QID, client_id(MOE_UID)).expect("moe ack grants writer"));
    let granted = lab.wait(&wait).expect("writer grant");
    assert!(granted > larry_gen, "granting a write bumps the generation");
    curly.cache.revoke(PLAN_QID, 0, u32::MAX);
    assert_eq!(curly.cache.dirty_blocks(PLAN_QID), 0, "flush clears the dirty bitmap");

    assert_eq!(larry.revoke(PLAN_QID, 0, u32::MAX), 1, "larry's page is revoked");
    assert_eq!(moe.revoke(PLAN_QID, 0, u32::MAX), 1, "moe's page is revoked");
    let reread = larry.read(PLAN_QID, updated);
    assert_eq!(reread, updated);
    assert_eq!(larry.wire_reads, 2, "the next read misses and observes the write");
}

#[test]
fn unresponsive_reader_is_fenced_without_its_pooled_sibling() {
    let lab = LeaseLab::new(1_000);
    let pooled = Arc::new(CapturingControl::new());
    lab.hub.register(client_id(EVE_UID), pooled.clone());
    lab.hub.register(client_id(BOB_UID), pooled.clone());

    lab.hub.acquire_read(PLAN_QID, client_id(EVE_UID), lab.now_ms()).expect("eve read lease");
    lab.hub.acquire_read(PLAN_QID, client_id(BOB_UID), lab.now_ms()).expect("bob read lease");
    let wait = lab
        .hub
        .request_write(PLAN_QID, client_id(MOE_UID), lab.now_ms())
        .expect("writer upgrade")
        .expect("readers need revocation");
    assert_eq!(pooled.calls().len(), 2, "one Control frame per tenant on the pooled connection");
    assert!(!lab.hub.on_revoke_ack(PLAN_QID, client_id(BOB_UID)).expect("bob acknowledges"));

    let before = lab.table().record(PLAN_QID).expect("lease record").lease_gen();
    assert!(
        lab.table().poll_timeouts(lab.now_ms() + LEASE_ACK_TIMEOUT_MS - 1).is_empty(),
        "the deadline has not expired yet"
    );
    let fences = lab.table().poll_timeouts(lab.now_ms() + LEASE_ACK_TIMEOUT_MS);
    assert_eq!(fences.len(), 1);
    assert_eq!(fences[0].writer, client_id(MOE_UID));
    assert_eq!(fences[0].fenced, vec![client_id(EVE_UID)], "only the silent client is fenced");
    let after = lab.table().record(PLAN_QID).expect("fenced lease record").lease_gen();
    assert!(after > before, "the server bumps lease_generation on timeout");

    assert!(lab.hub.is_client_fenced(client_id(EVE_UID)));
    assert!(
        !lab.hub.is_client_fenced(client_id(BOB_UID)),
        "TEST_POOLED_FENCE: the sibling tenant on the same pooled connection stays healthy"
    );
    assert!(matches!(
        lab.hub.acquire_read(PLAN_QID, client_id(EVE_UID), lab.now_ms()),
        Err(LeaseError::Fenced)
    ));
    assert!(matches!(
        lab.table().upgrade_write(PLAN_QID, client_id(EVE_UID), lab.now_ms()),
        Err(LeaseError::Fenced)
    ));

    let sibling_qid = 0x424f_4200;
    let sibling_gen = lab
        .hub
        .acquire_read(sibling_qid, client_id(BOB_UID), lab.now_ms())
        .expect("sibling tenant still transacts after the fence");
    assert!(sibling_gen >= 1);
    assert_eq!(lab.wait(&wait).expect("writer unblocked"), after);
}

#[test]
fn stale_and_forged_lease_capabilities_fail_closed() {
    let lab = LeaseLab::new(2_000);
    let old_gen =
        lab.hub.acquire_read(PLAN_QID, client_id(LARRY_UID), lab.now_ms()).expect("reader lease");
    let wait = lab
        .hub
        .request_write(PLAN_QID, client_id(CURLY_UID), lab.now_ms())
        .expect("writer upgrade")
        .expect("revoke required");
    assert!(lab.hub.on_revoke_ack(PLAN_QID, client_id(LARRY_UID)).expect("reader ack"));
    lab.wait(&wait).expect("writer granted");
    let current_gen = lab.table().record(PLAN_QID).expect("lease record").lease_gen();
    assert!(current_gen > old_gen);

    let stale =
        LeaseCapability { qid_path: PLAN_QID, client_id: client_id(CURLY_UID), lease_gen: old_gen };
    assert!(matches!(
        stale.check_write(lab.table()),
        Err(LeaseRefusal::StaleGeneration { held, current }) if held == old_gen && current == current_gen
    ));

    let forged = LeaseCapability {
        qid_path: PLAN_QID,
        client_id: client_id(LARRY_UID),
        lease_gen: current_gen,
    };
    assert!(matches!(
        forged.check_write(lab.table()),
        Err(LeaseRefusal::ForgedClient { client_id: forged_id, .. })
            if forged_id == client_id(LARRY_UID)
    ));

    let valid = LeaseCapability {
        qid_path: PLAN_QID,
        client_id: client_id(CURLY_UID),
        lease_gen: current_gen,
    };
    valid.check_write(lab.table()).expect("the writer's live capability is accepted");
}
