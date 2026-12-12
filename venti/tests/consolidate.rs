//! STOR-04: the consolidation policy — a pure function of occupancy and the
//! live blocks, selecting level 9-15 only for an arena below 40% occupancy.

use venti::compress::{ArenaId, CompressLevel, Compressor, ConsolidationPolicy, NoCompressor};

#[test]
fn the_default_policy_is_forty_percent_and_level_nine() {
    let policy = ConsolidationPolicy::default();
    assert_eq!(policy.below_occupancy_pct, 40);
    assert_eq!(policy.target, CompressLevel::Nine);
    assert_eq!(CompressLevel::Nine.zstd_level(), 9);
}

#[test]
fn an_arena_below_forty_percent_is_planned() {
    let policy = ConsolidationPolicy::default();
    for occupancy in [0u8, 1, 20, 39] {
        let plan = policy
            .plan(7, occupancy, &[3, 9])
            .unwrap_or_else(|| panic!("{occupancy}% must be planned"));
        assert_eq!(plan.arena, 7);
        assert_eq!(plan.target, CompressLevel::Nine);
        assert_eq!(plan.blocks, vec![3, 9]);
    }
}

#[test]
fn forty_percent_and_above_are_left_alone() {
    let policy = ConsolidationPolicy::default();
    for occupancy in [40u8, 41, 50, 80, 100] {
        assert_eq!(policy.plan(7, occupancy, &[3, 9]), None, "{occupancy}% must not be planned");
    }
}

#[test]
fn an_empty_arena_is_never_planned() {
    let policy = ConsolidationPolicy::default();
    assert_eq!(policy.plan(0, 0, &[]), None, "0% with no live block is a no-op");
}

#[test]
fn the_plan_lists_the_live_blocks_in_order_and_is_deterministic() {
    let policy = ConsolidationPolicy::default();
    let blocks = [11u32, 2, 5, 40, 3];
    let first = policy.plan(1, 39, &blocks).expect("39% is planned");
    let second = policy.plan(1, 39, &blocks).expect("the same call is the same plan");
    assert_eq!(first, second, "the plan is a pure function of its inputs");
    assert_eq!(first.blocks, blocks, "the arena-local block indices keep their order");
}

#[test]
fn a_custom_policy_uses_its_own_threshold_and_target() {
    let policy = ConsolidationPolicy { below_occupancy_pct: 10, target: CompressLevel::One };
    assert_eq!(policy.plan(1, 9, &[1]).expect("9% is below 10").target, CompressLevel::One);
    assert_eq!(policy.plan(1, 10, &[1]), None, "the threshold is strictly below");
    assert_eq!(policy.plan(1, 100, &[1]), None);
}

#[test]
fn with_no_compressor_the_plan_exists_but_reencodes_nothing() {
    let policy = ConsolidationPolicy::default();
    let plan = policy.plan(4, 12, &[0, 1, 2]).expect("12% is planned");
    assert_eq!(plan.target, CompressLevel::Nine);
    assert!(!plan.reencodes_under(NoCompressor.algo()), "no codec means zero re-encoded bytes");
}
