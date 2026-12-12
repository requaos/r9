//! STOR-10: one `SizingPlan` sizes the index, the cache and GC's presence
//! from the store and an explicit budget (D-27, D-28).  Two store sizes are
//! read, the parts re-sum against the budget, a budget below the head floor
//! is `NoMemory`, and the mount report names each size and its rule.

use std::vec::Vec;

use venti::VentiError;
use venti::blockdev::{BlockDevice, MemDevice, SparseDevice};
use venti::format;
use venti::index::{FLOOR_SLOTS, HEAD_BYTES_FLOOR, MIN_BUDGET_BYTES};
use venti::plan::{CACHE_FLOOR, PlanError, SizingPlan, store_blocks};
use venti::store::{OpenOptions, VentiStore};

const MIB: u64 = 1024 * 1024;
const TIB: u64 = 1024 * MIB * 1024;

#[test]
fn two_store_sizes_get_different_slots_capacities_and_caches_and_fit_the_budget() {
    let one_tib = SizingPlan::for_store(TIB, 24, 64 * MIB).expect("the 1 TiB plan");
    let three_hundred_tib =
        SizingPlan::for_store(300 * TIB, 24, 256 * MIB).expect("the 300 TiB plan");

    assert_eq!(one_tib.store_blocks, store_blocks(TIB, 24).expect("the geometry's count"));
    assert_eq!(
        three_hundred_tib.store_blocks,
        store_blocks(300 * TIB, 24).expect("the geometry's count")
    );
    assert!(three_hundred_tib.store_blocks > u32::MAX as u64, "300 TiB is past a u32 block count");
    assert_ne!(one_tib.index.slots, three_hundred_tib.index.slots, "the head counts differ");
    assert_ne!(
        one_tib.index.capacity, three_hundred_tib.index.capacity,
        "the entry capacities differ"
    );
    assert_ne!(one_tib.cache_bytes, three_hundred_tib.cache_bytes, "the cache sizes differ");

    for plan in [&one_tib, &three_hundred_tib] {
        assert!(plan.fits(), "the parts never exceed the budget");
        assert!(plan.index.head_bytes >= HEAD_BYTES_FLOOR, "the 16 MiB head floor holds");
        assert!(plan.index.slots as u64 >= FLOOR_SLOTS, "the head floor holds");
        assert_eq!(
            plan.index.head_bytes + plan.index.pool_bytes,
            plan.budget_bytes / 2,
            "the index is half the budget"
        );
        assert!(plan.cache_bytes >= CACHE_FLOOR, "the cache has its floor");
    }
}

#[test]
fn the_mount_report_names_each_size_and_what_set_it() {
    let plan = SizingPlan::for_store(300 * TIB, 24, 256 * MIB).expect("the plan");
    let report = plan.mount_report();
    assert_eq!(report, plan.mount_report(), "the same plan prints the same lines");
    assert_eq!(
        report,
        SizingPlan::for_store(300 * TIB, 24, 256 * MIB).expect("the plan").mount_report(),
        "the same store and budget print the same lines"
    );

    let lines: Vec<&str> = report.lines().collect();
    println!("{report}");
    assert!(
        lines.iter().any(|line| line.starts_with("venti: store ")
            && line.contains("blocks of 64 KiB")
            && line.contains(&format!("budget {}", plan.budget_bytes))),
        "the store line names the blocks and the budget"
    );
    assert!(
        lines.iter().any(|line| line.starts_with("venti: index ")
            && line.contains("two-byte heads")
            && line.contains("floor ")
            && line.contains("store wants ")),
        "the index line names the floor and the store's want"
    );
    assert!(
        lines.iter().any(|line| line.starts_with("fossil: cache ") && line.contains("budget/8")),
        "the cache line names the budget share that set it"
    );
    assert!(
        lines.iter().any(|line| line.starts_with("gc: presence ")
            && line.contains("per arena")
            && line.contains("one arena at a time")),
        "the presence line names one arena at a time"
    );
    assert!(report.contains("floor 16 MiB"), "the index rule is printed verbatim");
}

#[test]
fn a_budget_below_the_head_floor_fails_closed() {
    let error = SizingPlan::for_store(TIB, 24, 4 * MIB).expect_err("4 MiB cannot hold the floor");
    match error {
        VentiError::Plan(PlanError::NoMemory { needed, budget, structure }) => {
            assert_eq!(budget, 4 * MIB, "the offered budget is named");
            assert!(needed > budget, "needed names the shortfall");
            assert_eq!(structure, "index", "the structure that cannot be had is named");
        }
        other => panic!("a small budget is NoMemory, not {other:?}"),
    }
}

#[test]
fn a_forty_mib_budget_holds_the_sixteen_mib_head_floor() {
    let plan = SizingPlan::for_store(TIB, 24, 40 * MIB).expect("40 MiB holds the floor");
    assert_eq!(plan.index.head_bytes, HEAD_BYTES_FLOOR, "the floor is the head array");
    assert_eq!(
        plan.index.head_bytes + plan.index.pool_bytes,
        MIN_BUDGET_BYTES,
        "the index takes its own minimum and the cache yields"
    );
    assert!(plan.fits());
}

#[test]
fn one_store_opens_under_two_budgets_with_different_sizes() {
    let mut dev = SparseDevice::new(300 * TIB);
    format::format(&mut dev).expect("the 300 TiB store formats");
    let (store, small) =
        VentiStore::open_heap(dev, OpenOptions { budget_bytes: 64 * MIB, sizing: None })
            .expect("the 64 MiB budget opens");
    assert_eq!(small.sizing.budget_bytes, 64 * MIB, "the built plan names its budget");
    let dev = store.into_device();
    let (_store, large) =
        VentiStore::open_heap(dev, OpenOptions { budget_bytes: 256 * MIB, sizing: None })
            .expect("the 256 MiB budget opens");
    assert_ne!(small.sizing.index.slots, large.sizing.index.slots, "the head counts differ");
    assert_ne!(
        small.sizing.index.capacity, large.sizing.index.capacity,
        "the entry capacities differ"
    );
    assert!(small.sizing.fits() && large.sizing.fits(), "both plans fit their budgets");
}

#[test]
fn the_open_path_names_no_fixed_slot_count_and_no_static_structure() {
    fn core(source: &'static str) -> &'static str {
        source.split("#[cfg(test)]").next().expect("a core half")
    }
    let sources = [
        core(include_str!("../src/plan.rs")),
        core(include_str!("../src/store.rs")),
        core(include_str!("../src/index.rs")),
    ];
    for source in sources {
        assert!(!source.contains("const VENTI_INDEX_SLOTS"), "no boot-image slot constant");
        assert!(!source.contains("8_388_608"), "no literal head count");
        assert!(!source.contains("16_777_216"), "no arena-sized head count");
        for line in source.lines() {
            let line = line.trim_start();
            assert!(
                !line.starts_with("static ") && !line.starts_with("pub static "),
                "no static structure in the open path: {line}"
            );
        }
    }
    assert!(
        core(include_str!("../src/index.rs"))
            .contains("HEAD_BYTES_FLOOR / core::mem::size_of::<AtomicU16>()"),
        "the floor is derived from the head bytes, not a slot literal"
    );
}

#[test]
fn the_open_records_the_plan_and_refuses_a_plan_for_another_store() {
    let mut dev = MemDevice::new(16 * MIB as usize);
    format::format(&mut dev).expect("the device formats");
    let sizing = SizingPlan::for_store(dev.size(), 24, 64 * MIB).expect("the plan");
    let (store, report) = VentiStore::open_heap(
        dev,
        OpenOptions { budget_bytes: 64 * MIB, sizing: Some(sizing.clone()) },
    )
    .expect("the store opens");
    assert_eq!(report.sizing, sizing, "the report carries the plan");
    assert_eq!(store.report().sizing, sizing, "the store's report carries the plan");
    assert_eq!(report.index, sizing.index, "the report's index is the plan's row");

    let dev = store.into_device();
    let wrong = SizingPlan::for_store(2 * dev.size(), 24, 64 * MIB).expect("the other plan");
    let error = match VentiStore::open_heap(
        dev,
        OpenOptions { budget_bytes: 64 * MIB, sizing: Some(wrong) },
    ) {
        Ok(_) => panic!("a plan for another store size is refused"),
        Err(error) => error,
    };
    assert!(
        matches!(error, VentiError::Plan(PlanError::PlanMismatch { .. })),
        "the mismatch is named, not a silent re-plan"
    );
}
