//! STOR-02: the 64-bit fold is a hint.  Two scores that share the head fold
//! both resolve; two that share both folds are refused, never conflated; and
//! every candidate match compares all 32 score bytes.
//!
//! The scores are constructed byte by byte, not hashed, so each collision is
//! exact and the test cannot pass by luck.

use ds::tpht::chained::BANK_NODES;
use ds::tpht::store::{BoxedStore, bank_layout};
use venti::index::{FLOOR_SLOTS, IndexError, Insert, VentiTphtIndex, WORDS, plan_index};
use venti::score::{Score, chain_fold, head_fold};
use venti::tag::tag_addr;

type Index = VentiTphtIndex<BoxedStore<WORDS>>;

fn index() -> Index {
    Index::new(1 << 20, 64).expect("a 2 MiB head region and 64 banks")
}

/// A score built from its two folds and its tail, so a collision is exact.
fn score(head: u64, chain: u64, tail: [u8; 16]) -> Score {
    let mut s = [0u8; 32];
    s[0..8].copy_from_slice(&head.to_le_bytes());
    s[8..16].copy_from_slice(&chain.to_le_bytes());
    s[16..32].copy_from_slice(&tail);
    s
}

#[test]
fn two_scores_sharing_the_head_fold_both_resolve_to_their_own_entry() {
    let a = score(0x1111_2222_3333_4444, 0xAAAA_0000_0000_0001, [1; 16]);
    let b = score(0x1111_2222_3333_4444, 0xBBBB_0000_0000_0002, [2; 16]);
    assert_eq!(head_fold(&a), head_fold(&b), "the constructed pair shares the head fold");
    assert_ne!(chain_fold(&a), chain_fold(&b), "the constructed pair differs in the chain fold");

    let index = index();
    assert_eq!(index.insert(&a, 100).unwrap(), Insert::Inserted, "the first score inserts");
    assert_eq!(index.insert(&b, 200).unwrap(), Insert::Inserted, "the second score inserts");
    assert_eq!(index.lookup(&a), Some(100), "the first score resolves to its own entry");
    assert_eq!(index.lookup(&b), Some(200), "the second score resolves to its own entry");
}

#[test]
fn a_collision_on_both_folds_is_refused_never_conflated() {
    let a = score(0x5555_6666_7777_8888, 0xCCCC_0000_0000_0003, [3; 16]);
    let b = score(0x5555_6666_7777_8888, 0xCCCC_0000_0000_0003, [4; 16]);
    assert_eq!(head_fold(&a), head_fold(&b), "the pair shares the head fold");
    assert_eq!(chain_fold(&a), chain_fold(&b), "the pair shares the chain fold too");
    assert_ne!(a, b, "the two scores still differ in their last sixteen bytes");

    let index = index();
    assert_eq!(index.insert(&a, 10).unwrap(), Insert::Inserted, "the first score inserts");
    assert_eq!(
        index.insert(&b, 20),
        Err(IndexError::HintCollision),
        "the second score is refused, not written over the first"
    );
    assert_eq!(index.lookup(&a), Some(10), "the first entry still resolves");
    assert_eq!(index.lookup(&b), None, "the refused score resolves to nothing");
}

#[test]
fn lookup_of_an_absent_score_is_none_and_remove_is_once() {
    let index = index();
    let a = score(1, 2, [9; 16]);
    assert_eq!(index.lookup(&a), None, "a score never inserted resolves to nothing");
    assert_eq!(index.remove(&a), None, "removing an absent score yields nothing");

    index.insert(&a, 0x1234_5678_9ABC_DEF0).unwrap();
    assert_eq!(index.lookup(&a), Some(0x1234_5678_9ABC_DEF0), "the entry resolves");
    assert_eq!(index.remove(&a), Some(0x1234_5678_9ABC_DEF0), "remove returns the entry");
    assert_eq!(index.lookup(&a), None, "a removed score resolves to nothing");
    assert_eq!(index.remove(&a), None, "a second remove yields nothing");
}

#[test]
fn a_head_collision_cannot_remove_the_other_block() {
    let a = score(0x0F0F_0F0F_0F0F_0F0F, 0xA1, [0xA1; 16]);
    let b = score(0x0F0F_0F0F_0F0F_0F0F, 0xB2, [0xB2; 16]);
    let index = index();
    index.insert(&a, 1).unwrap();
    index.insert(&b, 2).unwrap();
    assert_eq!(index.remove(&b), Some(2), "the second block removes");
    assert_eq!(index.lookup(&a), Some(1), "the first block survives a head-fold collision");
    assert_eq!(index.lookup(&b), None, "the removed block is gone");
}

#[test]
fn an_entry_offset_for_block_2_to_the_33_round_trips() {
    let offset = tag_addr(64 * 1024, 1u64 << 33, 15).expect("block 2^33 slot 15 has a tag address");
    assert!(offset > u32::MAX as u64, "the entry offset is past 4 GiB: {offset}");
    let index = index();
    let a = score(7, 8, [7; 16]);
    index.insert(&a, offset).unwrap();
    assert_eq!(index.lookup(&a), Some(offset), "a past-4-GiB entry offset is not truncated");
}

#[test]
fn plan_index_names_the_floor_the_cap_and_the_capacity() {
    let one_tib_blocks = (1u64 << 40) / 65_536;
    let small =
        plan_index(one_tib_blocks, 32 * 1024 * 1024).expect("a 32 MiB budget holds the floor");
    assert_eq!(small.slots as u64, FLOOR_SLOTS, "1 TiB at 32 MiB sits exactly on the 16 MiB floor");
    assert!(small.slots.is_power_of_two(), "slots are a power of two");
    assert_eq!(small.head_bytes, small.slots as u64 * 2, "slots are two-byte chain heads");
    assert_eq!(small.head_bytes, 16 * 1024 * 1024, "the floor is 16 MiB of heads");
    assert_eq!(
        small.head_bytes + small.pool_bytes,
        32 * 1024 * 1024,
        "the budget splits floor and pool"
    );
    assert!(small.banks >= 64, "at least 64 banks from the pool");
    assert_eq!(small.capacity, small.banks as u64 * BANK_NODES as u64, "capacity is banks * 255");
    assert_eq!(
        plan_index(one_tib_blocks, 32 * 1024 * 1024).unwrap(),
        small,
        "the same inputs plan the same index"
    );

    let target = 4_955_731_456u64;
    let large =
        plan_index(target, 128 * 1024 * 1024).expect("a 128 MiB budget at the owner's target");
    assert_eq!(large.slots as u64, 33_554_432, "128 MiB caps the heads at 64 MiB");
    assert_eq!(large.head_bytes, 64 * 1024 * 1024, "the cap is half the budget");
    assert_eq!(large.pool_bytes, 64 * 1024 * 1024, "the other half is the entry pool");
    assert_eq!(
        large.banks as u64,
        (64 * 1024 * 1024) / bank_layout::<WORDS>().bytes as u64,
        "banks are the pool divided by one bank's bytes"
    );
    assert!(
        large.capacity < target,
        "the in-memory index is named as partial: {} < {target}",
        large.capacity
    );

    assert!(small.rule.contains("floor 16 MiB"), "the rule names the floor: {}", small.rule);
    assert!(
        small.rule.contains("16777216"),
        "the rule names the store's block count: {}",
        small.rule
    );
    assert!(
        large.rule.contains("4955731456"),
        "the rule names the target's blocks: {}",
        large.rule
    );
}

#[test]
fn a_budget_below_the_head_floor_is_refused_with_the_shortfall() {
    let err =
        plan_index(1 << 20, 16 * 1024 * 1024).expect_err("16 MiB cannot hold the 16 MiB floor");
    match err {
        IndexError::NoMemory { needed, budget } => {
            assert!(needed > budget, "the shortfall is named: needed {needed}, budget {budget}");
            assert_eq!(budget, 16 * 1024 * 1024, "the refused budget is reported");
            assert_eq!(needed, 32 * 1024 * 1024, "the smallest workable budget is twice the floor");
        }
        other => panic!("expected NoMemory, got {other:?}"),
    }
    assert!(
        plan_index(1 << 20, 32 * 1024 * 1024).is_ok(),
        "the smallest workable budget is accepted"
    );
}

#[test]
fn slots_must_be_a_power_of_two() {
    assert_eq!(
        Index::new(1_000, 64).err(),
        Some(IndexError::BadSlots),
        "a non-power-of-two head count is refused by the ds index"
    );
}
