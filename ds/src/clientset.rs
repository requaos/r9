//! clientset — the `ClientSet` integer-set algebra built on the Roaring
//! bitmap (DS-06).
//!
//! A reader cohort is almost always small, so `ClientSet` carries its first
//! values inline and upgrades to [`crate::roaring::RoaringBitmap`] only when
//! it outgrows them.  The canonical forms, fixed here, are: `Empty` for zero
//! ids, `Single` for one, `Inline` for two to four (`ids[..count]` sorted
//! ascending, unused entries zero) and `Roaring` once a fifth distinct id is
//! inserted.  A `Roaring` value does not downgrade when ids are removed: a
//! lease cohort that grew large is expected to stay large, and the inline
//! forms were sized for the common case, not for shrinking.
//!
//! The no-heap property for up to four clients is shown by the variants and
//! by `core::mem::size_of::<ClientSet>() <= 24`: `Empty`, `Single` and
//! `Inline` hold no pointer, so no allocation can happen in them.  A
//! counting-allocator proof is deliberately not used; that would need a third
//! module holding the restricted feature outside `ds/src/tpht/` (D-09).
//!
//! Every `Roaring` insert goes through `RoaringBitmap::insert_compact`, which
//! applies the smallest-form rewrite to the one container it touched (the
//! same rule `run_optimize` applies to every container).  Contiguous ids
//! therefore collapse into one run container, which matters for lease
//! cohorts built from a range.  The cost is one pass over one container per
//! insert (at most 8 KiB scanned); the lease path reads the cohort far more
//! often than it changes it (T-03-21 accepts the trade).

use alloc::boxed::Box;

use crate::roaring::RoaringBitmap;

/// A small reader cohort that upgrades to a Roaring bitmap beyond four ids.
#[derive(Clone)]
pub enum ClientSet {
    Empty,
    Single(u32),
    Inline { count: u8, ids: [u32; 4] },
    Roaring(Box<RoaringBitmap>),
}

impl ClientSet {
    /// An empty set.
    pub const fn new() -> Self {
        Self::Empty
    }

    /// Inserts `id`; returns whether it was absent.
    pub fn insert(&mut self, id: u32) -> bool {
        match self {
            Self::Empty => {
                *self = Self::Single(id);
                true
            }
            Self::Single(existing) => {
                if *existing == id {
                    return false;
                }
                let (low, high) = if *existing < id { (*existing, id) } else { (id, *existing) };
                *self = Self::Inline {
                    count: 2,
                    ids: [low, high, 0, 0],
                };
                true
            }
            Self::Inline { count, ids } => {
                let used = *count as usize;
                if ids[..used].contains(&id) {
                    return false;
                }
                if used < ids.len() {
                    let at = ids[..used].partition_point(|&existing| existing < id);
                    ids.copy_within(at..used, at + 1);
                    ids[at] = id;
                    *count += 1;
                    true
                } else {
                    let existing = *ids;
                    let mut bitmap = RoaringBitmap::new();
                    for value in existing {
                        bitmap.insert_compact(value);
                    }
                    bitmap.insert_compact(id);
                    *self = Self::Roaring(Box::new(bitmap));
                    true
                }
            }
            Self::Roaring(bitmap) => bitmap.insert_compact(id),
        }
    }

    /// Removes `id`; returns whether it was present.
    pub fn remove(&mut self, id: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::Single(existing) => {
                if *existing == id {
                    *self = Self::Empty;
                    true
                } else {
                    false
                }
            }
            Self::Inline { count, ids } => {
                let used = *count as usize;
                let at = match ids[..used].binary_search(&id) {
                    Ok(at) => at,
                    Err(_) => return false,
                };
                for index in at..used - 1 {
                    ids[index] = ids[index + 1];
                }
                ids[used - 1] = 0;
                *count -= 1;
                if *count == 1 {
                    let only = ids[0];
                    *self = Self::Single(only);
                }
                true
            }
            Self::Roaring(bitmap) => bitmap.remove(id),
        }
    }

    /// Atomically transfers one reader interest from `src_id` to `dst_id`.
    ///
    /// Returns `false`, mutating nothing, when `src_id` is absent.  A swap to
    /// the same id is a successful no-op.  `dst_id` joins the cohort first,
    /// deduplicating when a pooled co-tenant on the destination node already
    /// holds the same path; `src_id` leaves only when `keep_src` is false, so
    /// a process on the source node with another open FID on that path keeps
    /// its lease.  Four or fewer distinct readers never allocate.
    pub fn swap_client(&mut self, src_id: u32, dst_id: u32, keep_src: bool) -> bool {
        if !self.contains(src_id) {
            return false;
        }
        if src_id == dst_id {
            return true;
        }
        match self {
            Self::Empty => false,
            Self::Single(existing) => {
                if keep_src {
                    let only = *existing;
                    let (low, high) = if only < dst_id { (only, dst_id) } else { (dst_id, only) };
                    *self = Self::Inline { count: 2, ids: [low, high, 0, 0] };
                } else {
                    *existing = dst_id;
                }
                true
            }
            Self::Inline { count, ids } => {
                let used = *count as usize;
                let mut next = *ids;
                let src_at = match next[..used].binary_search(&src_id) {
                    Ok(at) => at,
                    Err(_) => return false,
                };
                let dst_present = next[..used].binary_search(&dst_id).is_ok();
                if keep_src {
                    if dst_present {
                        return true;
                    }
                    if used < next.len() {
                        let at = next[..used].partition_point(|&id| id < dst_id);
                        next.copy_within(at..used, at + 1);
                        next[at] = dst_id;
                        *ids = next;
                        *count += 1;
                        return true;
                    }
                    let mut bitmap = RoaringBitmap::new();
                    for id in next {
                        bitmap.insert_compact(id);
                    }
                    bitmap.insert_compact(dst_id);
                    *self = Self::Roaring(Box::new(bitmap));
                    return true;
                }
                if dst_present {
                    next.copy_within(src_at + 1..used, src_at);
                    next[used - 1] = 0;
                    let remaining = used - 1;
                    if remaining == 1 {
                        *self = Self::Single(next[0]);
                    } else {
                        *ids = next;
                        *count = remaining as u8;
                    }
                    return true;
                }
                // A same-shape replacement keeps a four-reader inline cohort.
                next[src_at] = dst_id;
                next[..used].sort_unstable();
                *ids = next;
                true
            }
            Self::Roaring(bitmap) => {
                bitmap.insert_compact(dst_id);
                if !keep_src {
                    bitmap.remove(src_id);
                }
                true
            }
        }
    }

    /// Whether `id` is present.
    pub fn contains(&self, id: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::Single(existing) => *existing == id,
            Self::Inline { count, ids } => ids[..*count as usize].binary_search(&id).is_ok(),
            Self::Roaring(bitmap) => bitmap.contains(id),
        }
    }

    /// The number of distinct ids.
    pub fn len(&self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Single(_) => 1,
            Self::Inline { count, .. } => *count as u64,
            Self::Roaring(bitmap) => bitmap.len(),
        }
    }

    /// Whether the set holds no ids.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Ascending iteration over the ids.
    pub fn iter(&self) -> Iter<'_> {
        let kind = match self {
            Self::Empty => IterKind::Empty,
            Self::Single(id) => IterKind::Single(core::iter::once(*id)),
            Self::Inline { count, ids } => IterKind::Inline(ids[..*count as usize].iter()),
            Self::Roaring(bitmap) => IterKind::Roaring(bitmap.iter()),
        };
        Iter { kind }
    }
}

impl Default for ClientSet {
    fn default() -> Self {
        Self::new()
    }
}

/// Ascending iterator over a [`ClientSet`].
pub struct Iter<'a> {
    kind: IterKind<'a>,
}

enum IterKind<'a> {
    Empty,
    Single(core::iter::Once<u32>),
    Inline(core::slice::Iter<'a, u32>),
    Roaring(crate::roaring::Iter<'a>),
}

impl Iterator for Iter<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        match &mut self.kind {
            IterKind::Empty => None,
            IterKind::Single(values) => values.next(),
            IterKind::Inline(values) => values.next().copied(),
            IterKind::Roaring(values) => values.next(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Eight literal seeds: every randomized case reproduces from its seed.
    const SEEDS: [u64; 8] = [
        0x0000_0000_0000_0001,
        0x5DEE_CE66_D1CE_4B1D,
        0x1234_5678_9ABC_DEF0,
        0xDEAD_BEEF_CAFE_F00D,
        0x0F1E_2D3C_4B5A_6978,
        0xA5A5_5A5A_1234_4321,
        0xFFFF_FFFF_0000_0000,
        0x9E37_79B9_7F4A_7C15,
    ];

    /// SplitMix64: a seeded generator with no dependency (RESEARCH
    /// "Don't Hand-Roll": no `rand`, no `proptest`).
    struct SplitMix64 {
        state: u64,
    }

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self { state: seed }
        }

        fn next_u64(&mut self) -> u64 {
            self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    fn inline_ids(set: &ClientSet) -> [u32; 4] {
        match set {
            ClientSet::Inline { ids, .. } => *ids,
            _ => panic!("expected the Inline variant"),
        }
    }

    fn ids(set: &ClientSet) -> Vec<u32> {
        set.iter().collect()
    }

    #[test]
    fn variant_progression() {
        let mut set = ClientSet::new();
        assert!(matches!(set, ClientSet::Empty), "a new set is Empty");
        assert_eq!(set.len(), 0);
        assert!(set.is_empty());

        assert!(set.insert(10), "the first id inserts");
        assert!(matches!(set, ClientSet::Single(10)), "one id gives Single");
        assert!(!set.insert(10), "a duplicate insert returns false");
        assert!(matches!(set, ClientSet::Single(10)), "a duplicate insert changes nothing");

        assert!(set.insert(20), "the second distinct id inserts");
        assert!(matches!(set, ClientSet::Inline { count: 2, .. }), "two ids give Inline");
        assert_eq!(inline_ids(&set), [10, 20, 0, 0], "Inline keeps its ids sorted and zero-fills the rest");

        assert!(!set.insert(10), "a duplicate insert at count 2 returns false");
        assert_eq!(set.len(), 2, "a duplicate insert at count 2 changes nothing");

        assert!(set.insert(30), "the third distinct id inserts");
        assert!(matches!(set, ClientSet::Inline { count: 3, .. }), "three ids stay Inline");
        assert!(set.insert(40), "the fourth distinct id inserts");
        assert!(matches!(set, ClientSet::Inline { count: 4, .. }), "four distinct ids give Inline");
        assert_eq!(inline_ids(&set), [10, 20, 30, 40]);

        assert!(!set.insert(20), "a duplicate insert at count 4 returns false");
        assert!(matches!(set, ClientSet::Inline { count: 4, .. }), "a duplicate at four ids stays Inline");

        assert!(set.insert(50), "the fifth distinct id inserts");
        match &set {
            ClientSet::Roaring(bitmap) => {
                assert_eq!(bitmap.len(), 5, "Roaring holds all five ids");
                for id in [10, 20, 30, 40, 50] {
                    assert!(bitmap.contains(id), "Roaring holds {id}");
                }
            }
            _ => panic!("the fifth distinct id must upgrade the set to Roaring"),
        }
        assert_eq!(set.len(), 5);
    }

    #[test]
    fn no_heap_up_to_four() {
        assert!(
            core::mem::size_of::<ClientSet>() <= 24,
            "ClientSet must stay at or below the RFC's 24 inline bytes, got {}",
            core::mem::size_of::<ClientSet>()
        );

        let mut set = ClientSet::new();
        for (inserted, id) in [7u32, 8, 9, 10].into_iter().enumerate() {
            assert!(matches!(
                set,
                ClientSet::Empty | ClientSet::Single(_) | ClientSet::Inline { .. }
            ));
            assert!(!matches!(set, ClientSet::Roaring(_)));
            assert!(set.insert(id), "insert {id}");
            assert_eq!(set.len(), inserted as u64 + 1);
            assert!(matches!(
                set,
                ClientSet::Empty | ClientSet::Single(_) | ClientSet::Inline { .. }
            ));
            assert!(!matches!(set, ClientSet::Roaring(_)), "no pointer up to four ids");
        }
        assert!(matches!(set, ClientSet::Inline { count: 4, .. }));
        assert!(set.insert(11), "the fifth id inserts");
        assert!(matches!(set, ClientSet::Roaring(_)), "the fifth distinct id is the first heap form");
    }

    #[test]
    fn removal_rules() {
        let mut set = ClientSet::new();
        assert!(set.insert(1));
        assert!(set.insert(2));
        assert!(matches!(set, ClientSet::Inline { count: 2, .. }));
        assert!(set.remove(1), "removing one of two inline ids succeeds");
        assert!(matches!(set, ClientSet::Single(2)), "Inline with two ids becomes Single");
        assert!(!set.remove(1), "removing an absent id returns false");
        assert!(set.remove(2), "removing the last single id succeeds");
        assert!(matches!(set, ClientSet::Empty), "Single becomes Empty");
        assert!(!set.remove(2), "removing from Empty returns false");

        let mut roaring = ClientSet::new();
        for id in [10u32, 20, 30, 40, 50] {
            assert!(roaring.insert(id));
        }
        assert!(matches!(roaring, ClientSet::Roaring(_)));
        for id in [10u32, 20, 30, 40, 50] {
            assert!(roaring.remove(id), "removing {id} from Roaring succeeds");
        }
        assert!(
            matches!(roaring, ClientSet::Roaring(_)),
            "Roaring does not downgrade when ids are removed"
        );
        assert!(roaring.is_empty(), "the emptied Roaring set has no ids");
        assert_eq!(roaring.len(), 0);
        assert!(!roaring.remove(10), "removing from an empty Roaring returns false");
    }

    #[test]
    fn contiguous_ids_collapse_to_one_run() {
        let ascending: Vec<u32> = (100..=4096).collect();

        let mut set = ClientSet::new();
        for &id in &ascending {
            assert!(set.insert(id), "ascending insert {id}");
        }
        match &set {
            ClientSet::Roaring(bitmap) => {
                assert_eq!(bitmap.len(), ascending.len() as u64, "all ids are present");
                assert_eq!(
                    bitmap.container_kinds(),
                    vec![crate::roaring::ContainerKind::Run],
                    "the contiguous cohort is one run container"
                );
                assert_eq!(bitmap.run_counts(), vec![1], "the run container holds exactly one run");
            }
            _ => panic!("4096 distinct ids must be a Roaring set"),
        }

        let mut rng = SplitMix64::new(SEEDS[0]);
        let mut shuffled = ascending.clone();
        for index in (1..shuffled.len()).rev() {
            let swap = (rng.next_u64() % (index as u64 + 1)) as usize;
            shuffled.swap(index, swap);
        }
        let mut set = ClientSet::new();
        for &id in &shuffled {
            assert!(set.insert(id), "shuffled insert {id}");
        }
        match &set {
            ClientSet::Roaring(bitmap) => {
                assert_eq!(bitmap.len(), shuffled.len() as u64, "all shuffled ids are present");
                assert_eq!(
                    bitmap.container_kinds(),
                    vec![crate::roaring::ContainerKind::Run],
                    "a shuffled contiguous cohort still collapses to one run container"
                );
                assert_eq!(bitmap.run_counts(), vec![1], "the shuffled cohort holds exactly one run");
            }
            _ => panic!("4096 distinct ids must be a Roaring set"),
        }
    }

    #[test]
    fn swap_client_absent_source_mutates_nothing() {
        let mut empty = ClientSet::new();
        assert!(!empty.swap_client(1, 2, false), "an empty cohort contains no source");
        assert!(empty.is_empty());

        let mut set = ClientSet::new();
        assert!(set.insert(7));
        assert!(!set.swap_client(8, 9, true), "an absent source fails even with keep_src");
        assert!(!set.swap_client(1, 2, false), "an absent source fails");
        assert_eq!(ids(&set), [7], "a failed swap mutates nothing");
    }

    #[test]
    fn swap_client_single_keeps_or_replaces() {
        let mut set = ClientSet::new();
        assert!(set.insert(10));
        assert!(set.swap_client(10, 20, false), "a single id moves");
        assert!(matches!(set, ClientSet::Single(20)));
        assert_eq!(set.len(), 1);

        assert!(set.swap_client(20, 20, true), "a self swap is a no-op success");
        assert!(matches!(set, ClientSet::Single(20)));

        assert!(set.swap_client(20, 30, true), "keep_src adds the destination");
        assert!(matches!(set, ClientSet::Inline { count: 2, .. }));
        assert_eq!(ids(&set), [20, 30], "keeping the source leaves two sorted readers");
    }

    #[test]
    fn swap_client_inline_dedups_and_compacts() {
        let mut set = ClientSet::new();
        for id in [10u32, 20, 30] {
            assert!(set.insert(id));
        }

        assert!(set.swap_client(10, 20, true), "keep_src deduplicates an existing destination");
        assert_eq!(ids(&set), [10, 20, 30], "keep_src keeps the source and the destination");

        assert!(set.swap_client(10, 25, true));
        assert_eq!(ids(&set), [10, 20, 25, 30], "keep_src inserts the destination sorted");

        assert!(set.swap_client(10, 25, false));
        assert_eq!(ids(&set), [20, 25, 30], "dropping the source compacts to three readers");

        assert!(set.swap_client(20, 30, false));
        assert_eq!(ids(&set), [25, 30], "removing a source already deduplicated keeps the count");

        assert!(set.swap_client(25, 40, false));
        assert_eq!(ids(&set), [30, 40], "an inline replacement stays sorted");
    }

    #[test]
    fn swap_client_inline_to_roaring_spill_and_no_downgrade() {
        let mut set = ClientSet::new();
        for id in [1u32, 2, 3, 4] {
            assert!(set.insert(id));
        }
        assert!(set.swap_client(1, 5, true), "keeping the source needs five readers");
        match &set {
            ClientSet::Roaring(bitmap) => assert_eq!(bitmap.len(), 5),
            _ => panic!("five distinct readers must spill to Roaring"),
        }

        assert!(set.swap_client(1, 2, false), "the Roaring path removes the source");
        assert_eq!(ids(&set), [2, 3, 4, 5]);
        assert!(matches!(set, ClientSet::Roaring(_)), "Roaring does not downgrade");
    }

    #[test]
    fn clientset_swap_client_handles_single_inline_compaction_and_roaring_zero_alloc() {
        let mut set = ClientSet::new();
        for id in [10u32, 20, 30, 40] {
            assert!(set.insert(id));
        }
        assert!(set.swap_client(10, 50, false));
        assert!(
            matches!(set, ClientSet::Inline { count: 4, .. }),
            "a one-for-one swap at four readers must not spill"
        );
        assert_eq!(ids(&set), [20, 30, 40, 50]);

        assert!(set.swap_client(20, 50, true), "a destination already reading is deduplicated");
        assert!(
            matches!(set, ClientSet::Inline { count: 4, .. }),
            "deduplication at four readers stays inline"
        );
        assert_eq!(ids(&set), [20, 30, 40, 50]);

        assert!(set.swap_client(20, 60, true));
        assert!(
            matches!(set, ClientSet::Roaring(_)),
            "the fifth distinct id is the first heap form"
        );
    }

    #[test]
    fn swap_client_matches_btreeset_model() {
        for seed in SEEDS {
            let mut rng = SplitMix64::new(seed);
            let mut set = ClientSet::new();
            let mut model: BTreeSet<u32> = BTreeSet::new();
            for id in 0..8u32 {
                if !rng.next_u64().is_multiple_of(3) {
                    assert!(set.insert(id));
                    model.insert(id);
                }
            }
            for _ in 0..400 {
                let src = (rng.next_u64() % 10) as u32;
                let dst = (rng.next_u64() % 12) as u32;
                let keep_src = !rng.next_u64().is_multiple_of(2);
                let expected = if !model.contains(&src) {
                    false
                } else {
                    if src != dst {
                        model.insert(dst);
                        if !keep_src {
                            model.remove(&src);
                        }
                    }
                    true
                };
                assert_eq!(
                    set.swap_client(src, dst, keep_src),
                    expected,
                    "swap {src}->{dst} keep_src={keep_src} disagrees with the model (seed {seed:#018x})"
                );
                assert_eq!(set.len(), model.len() as u64, "length disagrees with the model");
                let ours: Vec<u32> = set.iter().collect();
                let wanted: Vec<u32> = model.iter().copied().collect();
                assert_eq!(ours, wanted, "iteration order disagrees with the model");
            }
        }
    }

    #[test]
    fn matches_btreeset_model() {
        for seed in SEEDS {
            let mut rng = SplitMix64::new(seed);
            let mut set = ClientSet::new();
            let mut model: BTreeSet<u32> = BTreeSet::new();
            for step in 0..300 {
                let id = match rng.next_u64() % 8 {
                    0 => 0,
                    1 => u32::MAX,
                    2 => rng.next_u64() as u32 & 0xFFFF,
                    _ => rng.next_u64() as u32,
                };
                if !rng.next_u64().is_multiple_of(4) {
                    assert_eq!(
                        set.insert(id),
                        model.insert(id),
                        "insert disagrees with the BTreeSet model (seed {seed:#018x}, step {step}, id {id})"
                    );
                } else {
                    assert_eq!(
                        set.remove(id),
                        model.remove(&id),
                        "remove disagrees with the BTreeSet model (seed {seed:#018x}, step {step}, id {id})"
                    );
                }
                assert_eq!(
                    set.contains(id),
                    model.contains(&id),
                    "contains disagrees with the BTreeSet model (seed {seed:#018x}, step {step}, id {id})"
                );
                assert_eq!(
                    set.len(),
                    model.len() as u64,
                    "len disagrees with the BTreeSet model (seed {seed:#018x}, step {step})"
                );
                if step % 16 == 0 {
                    let ours: Vec<u32> = set.iter().collect();
                    let expected: Vec<u32> = model.iter().copied().collect();
                    assert_eq!(
                        ours, expected,
                        "ascending iteration disagrees with the BTreeSet model (seed {seed:#018x}, step {step})"
                    );
                }
            }
        }
    }
}
