//! plan — one budgeted sizing plan for every structure whose size depends
//! on the store or the machine (STOR-10, D-27, D-28).
//!
//! The store's block count sets the index's want, the arena width sets GC's
//! per-arena presence, and the caller's explicit budget is divided: the
//! index takes half (never less than its own 16 MiB head floor plus a
//! 64-bank pool), the cache takes an eighth (never less than 1 MiB), and
//! 1 MiB is kept back.  The cache yields first; the index and the presence
//! are never reduced, so a budget below the floor is
//! [`PlanError::NoMemory`], never a silent clamp.  The mount report prints
//! every size and what set it.
//!
//! The kernel-heap half of STOR-10 is not claimed: this is a userland
//! library and every structure comes from the plan's budget.  The mount
//! lines read in a kernel boot belong to the plan that mounts the engine.

use alloc::format;
use alloc::string::String;

use crate::VentiError;
use crate::format::Geometry;
use crate::index::{IndexError, IndexPlan, MIN_BUDGET_BYTES, plan_index};

/// The index's share of the budget: one half.
pub const INDEX_SHARE: u64 = 2;
/// The cache's share of the budget: one eighth.
pub const CACHE_SHARE: u64 = 8;
/// The cache's smallest capacity: 1 MiB.
pub const CACHE_FLOOR: u64 = 1024 * 1024;
/// GC's smallest presence allocation: 1 MiB.
pub const PRESENCE_FLOOR: u64 = 1024 * 1024;
/// The budget kept back from every structure: 1 MiB.
pub const RESERVE_BYTES: u64 = 1024 * 1024;

/// What a sizing plan can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// The budget cannot hold every structure's floor; `needed` and `budget`
    /// are bytes and `structure` names the first one that does not fit.
    NoMemory {
        /// The smallest budget that would work.
        needed: u64,
        /// The budget offered.
        budget: u64,
        /// The structure whose floor does not fit.
        structure: &'static str,
    },
    /// The plan was built for another store size (or arena width) than the
    /// device being opened.
    PlanMismatch {
        /// The plan's store size in bytes.
        planned: u64,
        /// The device's size in bytes.
        store: u64,
    },
}

/// One stated size for every structure that grows with the store or the
/// machine, and the figures that set them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizingPlan {
    /// The device's size in bytes.
    pub store_bytes: u64,
    /// The store's data super-blocks, from the geometry's one formula.
    pub store_blocks: u64,
    /// `log2` of blocks in one arena.
    pub arena_shift: u8,
    /// The memory budget in bytes.
    pub budget_bytes: u64,
    /// The index's rows, the rule that set each size included.
    pub index: IndexPlan,
    /// The Fossil block cache's capacity in bytes.
    pub cache_bytes: u64,
    /// GC's presence for one arena in bytes.
    pub gc_presence_bytes: u64,
    /// The budget kept back from every structure in bytes.
    pub reserve_bytes: u64,
}

impl SizingPlan {
    /// Plan every structure for a `store_bytes`-byte store of `arena_shift`-
    /// wide arenas and a `budget_bytes` memory budget.  Deterministic: the
    /// same three numbers give the same plan.
    pub fn for_store(
        store_bytes: u64,
        arena_shift: u8,
        budget_bytes: u64,
    ) -> Result<SizingPlan, VentiError> {
        let store_blocks = store_blocks(store_bytes, arena_shift)?;
        let arena_blocks = 1u64 << arena_shift;
        let gc_presence_bytes = (arena_blocks / 8).max(PRESENCE_FLOOR);
        let index_budget = (budget_bytes / INDEX_SHARE).max(MIN_BUDGET_BYTES);
        let needed = MIN_BUDGET_BYTES
            .checked_add(gc_presence_bytes)
            .and_then(|sum| sum.checked_add(CACHE_FLOOR))
            .and_then(|sum| sum.checked_add(RESERVE_BYTES))
            .unwrap_or(u64::MAX);

        if budget_bytes < MIN_BUDGET_BYTES {
            return Err(VentiError::Plan(PlanError::NoMemory {
                needed,
                budget: budget_bytes,
                structure: "index",
            }));
        }
        if budget_bytes < needed {
            let structure = if budget_bytes < MIN_BUDGET_BYTES.saturating_add(gc_presence_bytes) {
                "gc presence"
            } else {
                "cache"
            };
            return Err(VentiError::Plan(PlanError::NoMemory {
                needed,
                budget: budget_bytes,
                structure,
            }));
        }

        let index = plan_index(store_blocks, index_budget).map_err(|error| match error {
            IndexError::NoMemory { .. } => VentiError::Plan(PlanError::NoMemory {
                needed,
                budget: budget_bytes,
                structure: "index",
            }),
            other => VentiError::Index(other),
        })?;

        let index_bytes = index.head_bytes.checked_add(index.pool_bytes).unwrap_or(u64::MAX);
        let fixed = index_bytes
            .checked_add(gc_presence_bytes)
            .and_then(|sum| sum.checked_add(RESERVE_BYTES))
            .unwrap_or(u64::MAX);
        let max_cache = budget_bytes.saturating_sub(fixed);
        let cache_bytes = (budget_bytes / CACHE_SHARE).max(CACHE_FLOOR).min(max_cache);
        if cache_bytes < CACHE_FLOOR {
            return Err(VentiError::Plan(PlanError::NoMemory {
                needed: fixed.checked_add(CACHE_FLOOR).unwrap_or(u64::MAX),
                budget: budget_bytes,
                structure: "cache",
            }));
        }

        Ok(SizingPlan {
            store_bytes,
            store_blocks,
            arena_shift,
            budget_bytes,
            index,
            cache_bytes,
            gc_presence_bytes,
            reserve_bytes: RESERVE_BYTES,
        })
    }

    /// Whether every part, re-summed, fits the budget.
    pub fn fits(&self) -> bool {
        let mut sum = 0u64;
        for part in [
            self.index.head_bytes,
            self.index.pool_bytes,
            self.cache_bytes,
            self.gc_presence_bytes,
            self.reserve_bytes,
        ] {
            match sum.checked_add(part) {
                Some(next) => sum = next,
                None => return false,
            }
        }
        sum <= self.budget_bytes
    }

    /// The mount report: one line per structure, each naming its size and
    /// what set it, and the index's rule verbatim.
    pub fn mount_report(&self) -> String {
        let index_bytes = self.index.head_bytes + self.index.pool_bytes;
        let arena_blocks = 1u64 << self.arena_shift;
        format!(
            "venti: store {} = {} blocks of 64 KiB; budget {}\n\
             venti: index {}: heads {} ({} two-byte heads; floor {}), pool {} ({} banks, {} entries; store wants {})\n\
             fossil: cache {} (budget/{})\n\
             gc: presence {} per arena ({} blocks; one arena at a time)\n\
             venti: index rule {}",
            self.store_bytes,
            self.store_blocks,
            self.budget_bytes,
            index_bytes,
            self.index.head_bytes,
            self.index.slots,
            crate::index::HEAD_BYTES_FLOOR,
            self.index.pool_bytes,
            self.index.banks,
            self.index.capacity,
            self.store_blocks,
            self.cache_bytes,
            CACHE_SHARE,
            self.gc_presence_bytes,
            arena_blocks,
            self.index.rule,
        )
    }
}

/// The store's data super-block count: the geometry's one formula, exposed
/// so a test can hold the plan's figure to it.
pub fn store_blocks(store_bytes: u64, arena_shift: u8) -> Result<u64, VentiError> {
    Ok(Geometry::new(store_bytes, arena_shift)?.block_count)
}
