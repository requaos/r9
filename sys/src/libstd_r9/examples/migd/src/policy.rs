//! Deterministic pre-copy convergence and contiguous dirty-run coalescing.
//!
//! The threshold is 64 pages (256 KiB): one `BulkPage` burst of at most 64
//! pages fits the negotiated msize budget and keeps the freeze window inside
//! the 15 ms cutover target.  Divergence is bounded in two strikes and by the
//! hard round ceiling, so a hostile mutator can never pin pre-copy open.

/// Hard ceiling on iterative pre-copy passes.
pub const MAX_PRECOPY_ROUNDS: u32 = 8;
/// Converged when the dirty working set is at most this many 4 KiB pages.
pub const STOP_AND_COPY_PAGE_THRESHOLD: u64 = 64;
/// One `Tstream` `BulkPage` packet carries at most 64 pages (256 KiB).
pub const BULK_BATCH_MAX_PAGES: usize = 64;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PreCopyDecision {
    /// Run another `/proc/<pid>/dirty` pass.
    ContinuePreCopy,
    /// The dirty set is small enough to freeze now.
    EnterStopAndCopyConverged,
    /// The mutator is diverging or the round ceiling was reached.
    EnterStopAndCopyBounded,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ConvergenceTracker {
    pub round: u32,
    pub prev_dirty_pages: Option<u64>,
    pub stall_strikes: u8,
    pub max_rounds: u32,
    pub page_threshold: u64,
}

impl ConvergenceTracker {
    pub const fn new(max_rounds: u32, page_threshold: u64) -> Self {
        Self { round: 0, prev_dirty_pages: None, stall_strikes: 0, max_rounds, page_threshold }
    }

    pub fn evaluate_round(&mut self, dirty_pages: u64) -> PreCopyDecision {
        self.round = self.round.saturating_add(1);

        if dirty_pages <= self.page_threshold {
            return PreCopyDecision::EnterStopAndCopyConverged;
        }
        if self.round >= self.max_rounds {
            return PreCopyDecision::EnterStopAndCopyBounded;
        }
        if let Some(prev) = self.prev_dirty_pages {
            // dirty >= 0.90 * prev, without floating point.
            if dirty_pages.saturating_mul(10) >= prev.saturating_mul(9) {
                self.stall_strikes = self.stall_strikes.saturating_add(1);
                if self.stall_strikes >= 2 {
                    return PreCopyDecision::EnterStopAndCopyBounded;
                }
            } else {
                self.stall_strikes = 0;
            }
        }
        self.prev_dirty_pages = Some(dirty_pages);
        PreCopyDecision::ContinuePreCopy
    }
}

/// A contiguous run of dirty virtual pages `[start_vpage, start_vpage + count)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirtyPageRun {
    pub start_vpage: u64,
    pub page_count: usize,
}

/// Coalesce sorted `vpage_idx` values into contiguous `<= 64`-page bursts.
pub fn coalesce_dirty_runs(sorted_vpages: &[u64]) -> Vec<DirtyPageRun> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < sorted_vpages.len() {
        let start = sorted_vpages[i];
        let mut count = 1usize;
        while i + count < sorted_vpages.len()
            && count < BULK_BATCH_MAX_PAGES
            && start.checked_add(count as u64) == Some(sorted_vpages[i + count])
        {
            count += 1;
        }
        runs.push(DirtyPageRun { start_vpage: start, page_count: count });
        i += count;
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converges_under_the_page_threshold() {
        let mut tracker = ConvergenceTracker::new(MAX_PRECOPY_ROUNDS, 64);
        assert_eq!(tracker.evaluate_round(65), PreCopyDecision::ContinuePreCopy);
        assert_eq!(tracker.evaluate_round(64), PreCopyDecision::EnterStopAndCopyConverged);
    }

    #[test]
    fn bounds_a_divergent_mutator_in_two_strikes_and_at_the_round_cap() {
        let mut tracker = ConvergenceTracker::new(MAX_PRECOPY_ROUNDS, 64);
        assert_eq!(tracker.evaluate_round(1_000), PreCopyDecision::ContinuePreCopy);
        assert_eq!(tracker.evaluate_round(950), PreCopyDecision::ContinuePreCopy);
        assert_eq!(tracker.evaluate_round(900), PreCopyDecision::EnterStopAndCopyBounded);

        let mut capped = ConvergenceTracker::new(2, 64);
        assert_eq!(capped.evaluate_round(1_000), PreCopyDecision::ContinuePreCopy);
        assert_eq!(capped.evaluate_round(1), PreCopyDecision::EnterStopAndCopyConverged);
        let mut capped = ConvergenceTracker::new(1, 0);
        assert_eq!(capped.evaluate_round(1_000), PreCopyDecision::EnterStopAndCopyBounded);
    }

    #[test]
    fn coalesces_contiguous_vpages_into_64_page_bursts() {
        let vpages: Vec<u64> = (0..130).collect();
        let runs = coalesce_dirty_runs(&vpages);
        assert_eq!(
            runs,
            vec![
                DirtyPageRun { start_vpage: 0, page_count: 64 },
                DirtyPageRun { start_vpage: 64, page_count: 64 },
                DirtyPageRun { start_vpage: 128, page_count: 2 },
            ]
        );
        assert_eq!(
            coalesce_dirty_runs(&[2, 3, 7, 9]),
            vec![
                DirtyPageRun { start_vpage: 2, page_count: 2 },
                DirtyPageRun { start_vpage: 7, page_count: 1 },
                DirtyPageRun { start_vpage: 9, page_count: 1 },
            ]
        );
        assert_eq!(
            coalesce_dirty_runs(&[u64::MAX - 1, u64::MAX]),
            vec![DirtyPageRun { start_vpage: u64::MAX - 1, page_count: 2 }]
        );
    }
}
