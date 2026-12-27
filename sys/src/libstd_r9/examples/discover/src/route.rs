//! Throughput-aware route scoring and anti-flap selection for discovery.
//!
//! Scores are estimates of request completion time in microseconds. Explicit
//! policy priority always dominates the score, checkpoint isolation keys are
//! never mixed, and switching away from a healthy active route requires a
//! hysteresis margin and dwell interval. Authenticated drop penalties decay
//! so old loss does not poison a route forever.

#![forbid(unsafe_code)]

use super::Endpoint;

pub const ROUTE_FLAG_SOFT_MOUNT: u16 = 0x0001;
pub const ROUTE_FLAG_DEGRADED: u16 = 0x0002;
pub const ROUTE_FLAG_REKEYING: u16 = 0x0004;
pub const ROUTE_FLAG_RELAY_HOP: u16 = 0x0008;
pub const ROUTE_FLAG_RBAC_SHAPING: u16 = 0x0010;
pub const ROUTE_FLAGS_KNOWN: u16 = 0x001F;

pub const COLD_PRIOR_SRTT_US: u64 = 1_000;
pub const MIN_EFFECTIVE_BPS: u64 = 131_072;
pub const DEFAULT_COLD_PRIOR_BPS: u64 = 12_500_000;
pub const METADATA_TRANSFER_BYTES: u64 = 512;
pub const BULK_TRANSFER_BYTES: u64 = 65_536;
pub const DROP_PENALTY_US: u64 = 25_000;
pub const DROP_DECAY_MS: u64 = 16_000;
pub const SHAPING_PENALTY_PER_Q8_US: u64 = 2_000;
pub const HYSTERESIS_PERMILLE: u64 = 125;
pub const MIN_SWITCH_INTERVAL_MS: u64 = 2_000;
pub const DEFERRED_DEGRADED_COST_US: u64 = u64::MAX / 4;
pub const MAX_ROUTE_CANDIDATES: usize = 4;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TransferClass {
    Metadata,
    Bulk,
}

impl TransferClass {
    pub const fn expected_bytes(self) -> u64 {
        match self {
            Self::Metadata => METADATA_TRANSFER_BYTES,
            Self::Bulk => BULK_TRANSFER_BYTES,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RouteScoreError {
    ReservedFlags,
}

impl std::fmt::Display for RouteScoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for RouteScoreError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteMetrics {
    pub endpoint: Endpoint,
    /// Explicit policy priority (higher wins); never overridden by cost.
    pub explicit_priority: u8,
    /// Opaque isolation key (checkpoint rank-private layer); candidates in
    /// different keys are never compared or switched between.
    pub isolation: Option<u64>,
    /// Normalized connection/edge flags.
    pub flags: u16,
    pub feedback_scale_q8: u8,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub drop_count: u64,
    pub policy_seq: u64,
}

impl RouteMetrics {
    pub fn cold(endpoint: Endpoint, explicit_priority: u8, isolation: Option<u64>) -> Self {
        Self {
            endpoint,
            explicit_priority,
            isolation,
            flags: 0,
            feedback_scale_q8: 255,
            rx_bps: 0,
            tx_bps: 0,
            srtt_us: 0,
            rttvar_us: 0,
            min_rtt_us: 0,
            inflight_bytes: 0,
            drop_count: 0,
            policy_seq: 0,
        }
    }

    pub fn normalized_flags(&self) -> Result<u16, RouteScoreError> {
        if self.flags & !ROUTE_FLAGS_KNOWN != 0 {
            return Err(RouteScoreError::ReservedFlags);
        }
        Ok(self.flags)
    }

    pub fn degraded(&self) -> bool {
        self.flags & ROUTE_FLAG_DEGRADED != 0
    }

    /// Decayed authenticated-drop penalty carried into a new sample.
    pub fn decayed_drop_penalty(&self, penalty_us: u64, elapsed_ms: u64) -> u64 {
        if elapsed_ms >= DROP_DECAY_MS {
            return 0;
        }
        let remain = u128::from(DROP_DECAY_MS - elapsed_ms);
        let value = u128::from(penalty_us) * remain / u128::from(DROP_DECAY_MS);
        value.min(u128::from(u64::MAX)) as u64
    }

    pub fn score(
        &self,
        transfer: TransferClass,
        cold_prior_bps: u64,
        decayed_drop_penalty_us: u64,
    ) -> Result<RouteScore, RouteScoreError> {
        let normalized_flags = self.normalized_flags()?;
        if self.degraded() {
            return Ok(RouteScore {
                cost_us: DEFERRED_DEGRADED_COST_US,
                normalized_flags,
                shaping_penalty_us: 0,
                drop_penalty_us: decayed_drop_penalty_us,
                effective_bps: 0,
                degraded: true,
                shape_q8: self.feedback_scale_q8,
            });
        }
        let rtt_base_us = if self.srtt_us == 0 {
            COLD_PRIOR_SRTT_US
        } else {
            u64::from(self.srtt_us).saturating_add(u64::from(self.rttvar_us).saturating_mul(2))
        };
        let observed_peak_bps = self.rx_bps.max(self.tx_bps);
        let effective_bps = observed_peak_bps
            .max(cold_prior_bps)
            .max(MIN_EFFECTIVE_BPS);
        let queued = transfer
            .expected_bytes()
            .saturating_add(u64::from(self.inflight_bytes));
        let drain_time_us = u64::try_from(
            u128::from(queued)
                .saturating_mul(1_000_000)
                / u128::from(effective_bps),
        )
        .unwrap_or(u64::MAX);
        let shape_q8 = if normalized_flags & ROUTE_FLAG_RBAC_SHAPING != 0 {
            self.feedback_scale_q8.min(254)
        } else {
            self.feedback_scale_q8
        };
        let shaping_penalty_us = u64::from(255u16.saturating_sub(u16::from(shape_q8)))
            .saturating_mul(SHAPING_PENALTY_PER_Q8_US);
        let cost_us = rtt_base_us
            .saturating_add(drain_time_us)
            .saturating_add(shaping_penalty_us)
            .saturating_add(decayed_drop_penalty_us);
        Ok(RouteScore {
            cost_us,
            normalized_flags,
            shaping_penalty_us,
            drop_penalty_us: decayed_drop_penalty_us,
            effective_bps,
            degraded: false,
            shape_q8,
        })
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RouteScore {
    pub cost_us: u64,
    pub normalized_flags: u16,
    pub shaping_penalty_us: u64,
    pub drop_penalty_us: u64,
    pub effective_bps: u64,
    pub degraded: bool,
    pub shape_q8: u8,
}

#[derive(Clone, Debug)]
struct CandidateState {
    metrics: RouteMetrics,
    last_drop_count: u64,
    last_policy_seq: u64,
    drop_penalty_us: u64,
    last_update_ms: u64,
}

impl CandidateState {
    fn new(metrics: RouteMetrics, now_ms: u64) -> Self {
        let penalty = metrics.drop_count.saturating_mul(DROP_PENALTY_US);
        Self {
            last_drop_count: metrics.drop_count,
            last_policy_seq: metrics.policy_seq,
            drop_penalty_us: penalty,
            last_update_ms: now_ms,
            metrics,
        }
    }

    fn penalty_at(&self, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.last_update_ms);
        self.metrics.decayed_drop_penalty(self.drop_penalty_us, elapsed)
    }

    fn score(
        &self,
        transfer: TransferClass,
        cold_prior_bps: u64,
        now_ms: u64,
    ) -> Result<RouteScore, RouteScoreError> {
        self.metrics
            .score(transfer, cold_prior_bps, self.penalty_at(now_ms))
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RouteChoice {
    pub endpoint: Endpoint,
    pub explicit_priority: u8,
    pub cost_us: u64,
    pub degraded: bool,
    pub switched: bool,
    pub active_cost_us: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct RouteSelector {
    candidates: Vec<CandidateState>,
    active: Option<Endpoint>,
    last_switch_ms: Option<u64>,
}

impl RouteSelector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self) -> Option<Endpoint> {
        self.active
    }

    pub fn candidate_count(&self) -> usize {
        self.candidates.len()
    }

    pub fn candidate(&self, endpoint: Endpoint) -> Option<&RouteMetrics> {
        self.candidates
            .iter()
            .find(|candidate| candidate.metrics.endpoint == endpoint)
            .map(|candidate| &candidate.metrics)
    }

    pub fn observe(
        &mut self,
        metrics: RouteMetrics,
        transfer: TransferClass,
        now_ms: u64,
    ) -> Result<RouteScore, RouteScoreError> {
        let sample_penalty = metrics.drop_count.saturating_mul(DROP_PENALTY_US);
        metrics.score(transfer, DEFAULT_COLD_PRIOR_BPS, sample_penalty)?;
        if let Some(candidate) = self
            .candidates
            .iter_mut()
            .find(|candidate| candidate.metrics.endpoint == metrics.endpoint)
        {
            let elapsed = now_ms.saturating_sub(candidate.last_update_ms);
            let mut penalty = candidate
                .metrics
                .decayed_drop_penalty(candidate.drop_penalty_us, elapsed);
            let delta = if metrics.policy_seq == candidate.last_policy_seq {
                metrics.drop_count.saturating_sub(candidate.last_drop_count)
            } else {
                0
            };
            penalty = penalty.saturating_add(delta.saturating_mul(DROP_PENALTY_US));
            candidate.metrics = metrics;
            candidate.last_drop_count = candidate.metrics.drop_count;
            candidate.last_policy_seq = candidate.metrics.policy_seq;
            candidate.drop_penalty_us = penalty;
            candidate.last_update_ms = now_ms;
            return candidate.score(transfer, DEFAULT_COLD_PRIOR_BPS, now_ms);
        }
        let new_score = metrics.score(transfer, DEFAULT_COLD_PRIOR_BPS, sample_penalty)?;
        if self.candidates.len() < MAX_ROUTE_CANDIDATES {
            self.candidates.push(CandidateState::new(metrics, now_ms));
            return Ok(new_score);
        }
        let mut worst: Option<(usize, RouteScore, Endpoint)> = None;
        for (index, candidate) in self.candidates.iter().enumerate() {
            if Some(candidate.metrics.endpoint) == self.active {
                continue;
            }
            let Ok(score) = candidate.score(transfer, DEFAULT_COLD_PRIOR_BPS, now_ms) else {
                continue;
            };
            let replace = match worst {
                None => true,
                Some((_, worst_score, worst_endpoint)) => {
                    (score.cost_us, candidate.metrics.endpoint)
                        > (worst_score.cost_us, worst_endpoint)
                }
            };
            if replace {
                worst = Some((index, score, candidate.metrics.endpoint));
            }
        }
        if let Some((index, worst_score, worst_endpoint)) = worst
            && (new_score.cost_us, metrics.endpoint) < (worst_score.cost_us, worst_endpoint)
        {
            self.candidates[index] = CandidateState::new(metrics, now_ms);
        }
        Ok(new_score)
    }

    pub fn set_active_endpoint(
        &mut self,
        endpoint: Endpoint,
        isolation: Option<u64>,
        now_ms: u64,
    ) {
        if !self
            .candidates
            .iter()
            .any(|candidate| candidate.metrics.endpoint == endpoint)
        {
            let metrics = RouteMetrics::cold(endpoint, 0, isolation);
            if self.candidates.len() < MAX_ROUTE_CANDIDATES {
                self.candidates.push(CandidateState::new(metrics, now_ms));
            }
        }
        self.active = Some(endpoint);
        self.last_switch_ms = Some(now_ms);
    }

    pub fn select(
        &mut self,
        transfer: TransferClass,
        cold_prior_bps: u64,
        now_ms: u64,
        required_isolation: Option<u64>,
    ) -> Option<RouteChoice> {
        let active = self.active;
        let active_state = active.and_then(|endpoint| {
            self.candidates
                .iter()
                .find(|candidate| candidate.metrics.endpoint == endpoint)
        });
        let active_cost_us = active_state.and_then(|state| {
            (state.metrics.isolation == required_isolation)
                .then(|| state.score(transfer, cold_prior_bps, now_ms).ok())
                .flatten()
                .map(|score| score.cost_us)
        });
        let mut best: Option<(u8, u64, Endpoint, bool)> = None;
        for candidate in &self.candidates {
            if candidate.metrics.isolation != required_isolation {
                continue;
            }
            let Ok(score) = candidate.score(transfer, cold_prior_bps, now_ms) else {
                continue;
            };
            let priority = candidate.metrics.explicit_priority;
            let replace = match &best {
                None => true,
                Some((best_priority, best_cost, best_endpoint, _)) => {
                    priority > *best_priority
                        || (priority == *best_priority
                            && (score.cost_us, candidate.metrics.endpoint)
                                < (*best_cost, *best_endpoint))
                }
            };
            if replace {
                best = Some((
                    priority,
                    score.cost_us,
                    candidate.metrics.endpoint,
                    score.degraded,
                ));
            }
        }
        let (priority, cost_us, candidate_endpoint, candidate_degraded) = best?;
        let active_in_group = active.and_then(|endpoint| {
            self.candidates
                .iter()
                .find(|candidate| candidate.metrics.endpoint == endpoint)
                .filter(|candidate| candidate.metrics.isolation == required_isolation)
                .map(|candidate| (candidate.metrics.explicit_priority, candidate.metrics.degraded()))
        });
        let mut chosen = candidate_endpoint;
        let mut switched = false;
        if let Some(active_endpoint) = active
            && active_endpoint != candidate_endpoint
            && let Some((active_priority, active_degraded)) = active_in_group
        {
            let active_cost = active_cost_us.unwrap_or(DEFERRED_DEGRADED_COST_US);
            let priority_up = priority > active_priority;
            let active_is_degraded = active_degraded || active_cost >= DEFERRED_DEGRADED_COST_US;
            let (hysteresis_ok, dwell_ok) = if active_is_degraded {
                (true, true)
            } else {
                let margin = active_cost
                    .saturating_mul(HYSTERESIS_PERMILLE)
                    / 1000;
                let margin = margin.max(1);
                let hysteresis_ok = candidate_degraded == false
                    && cost_us.saturating_add(margin) < active_cost;
                let dwell_ok = self
                    .last_switch_ms
                    .is_none_or(|at| now_ms.saturating_sub(at) >= MIN_SWITCH_INTERVAL_MS);
                (hysteresis_ok, dwell_ok)
            };
            if priority_up {
                switched = true;
            } else if priority == active_priority {
                if candidate_degraded {
                    chosen = active_endpoint;
                } else if hysteresis_ok && dwell_ok {
                    switched = true;
                } else {
                    chosen = active_endpoint;
                }
            } else {
                chosen = active_endpoint;
            }
        } else if active != Some(candidate_endpoint) {
            // No active candidate in this isolation group: selecting a fresh
            // endpoint is a switch, subject to deterministic best choice.
            switched = true;
        }
        let chosen_cost = if chosen == candidate_endpoint {
            cost_us
        } else {
            active_cost_us.unwrap_or(cost_us)
        };
        let chosen_degraded = if chosen == candidate_endpoint {
            candidate_degraded
        } else {
            active_state.is_some_and(|state| state.metrics.degraded())
        };
        if switched {
            self.active = Some(chosen);
            self.last_switch_ms = Some(now_ms);
        }
        Some(RouteChoice {
            endpoint: chosen,
            explicit_priority: priority,
            cost_us: chosen_cost,
            degraded: chosen_degraded,
            switched,
            active_cost_us,
        })
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(last: u8) -> Endpoint {
        let mut addr = [0u8; 16];
        addr[15] = last;
        Endpoint { addr, port: 564, family: 4 }
    }

    fn sample(last: u8, srtt_us: u32) -> RouteMetrics {
        let mut metrics = RouteMetrics::cold(endpoint(last), 0, None);
        metrics.srtt_us = srtt_us;
        metrics.rttvar_us = 100;
        metrics
    }

    #[test]
    fn cold_prior_flags_headroom_shaping_and_strict_flags() {
        let cold = RouteMetrics::cold(endpoint(1), 0, None);
        let cold_score = cold
            .score(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 0)
            .unwrap();
        assert_eq!(cold_score.cost_us, 1_040, "1 ms cold RTT prior + 512 B serialization");
        assert_eq!(cold_score.normalized_flags, 0);

        let mut loaded = sample(2, 2_000);
        loaded.rx_bps = 100_000_000;
        loaded.inflight_bytes = 64 * 1024;
        let loaded_score = loaded
            .score(TransferClass::Bulk, DEFAULT_COLD_PRIOR_BPS, 0)
            .unwrap();
        let mut empty = sample(2, 2_000);
        empty.rx_bps = 100_000_000;
        let empty_score = empty
            .score(TransferClass::Bulk, DEFAULT_COLD_PRIOR_BPS, 0)
            .unwrap();
        assert!(loaded_score.cost_us > empty_score.cost_us, "inflight headroom raises cost");

        let mut degraded = sample(3, 100);
        degraded.flags = ROUTE_FLAG_DEGRADED;
        let degraded_score = degraded
            .score(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 0)
            .unwrap();
        assert!(degraded_score.degraded);
        assert_eq!(degraded_score.cost_us, DEFERRED_DEGRADED_COST_US);

        let mut shaped = sample(4, 1_000);
        shaped.flags = ROUTE_FLAG_RBAC_SHAPING;
        shaped.feedback_scale_q8 = 51;
        let shaped_score = shaped
            .score(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 0)
            .unwrap();
        assert_eq!(shaped_score.shaping_penalty_us, (255 - 51) * 2_000);
        assert!(shaped_score.cost_us > sample(4, 1_000).score(
            TransferClass::Metadata,
            DEFAULT_COLD_PRIOR_BPS,
            0
        ).unwrap().cost_us);

        let mut invalid = sample(5, 1_000);
        invalid.flags = 0x8000;
        assert_eq!(
            invalid.score(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 0),
            Err(RouteScoreError::ReservedFlags)
        );
    }

    #[test]
    fn recent_drop_penalty_decays_and_does_not_poison_forever() {
        let mut selector = RouteSelector::new();
        selector.set_active_endpoint(endpoint(1), None, 0);
        let mut metrics = sample(1, 1_000);
        metrics.drop_count = 2;
        let initial = selector.observe(metrics.clone(), TransferClass::Metadata, 0).unwrap();
        assert_eq!(initial.drop_penalty_us, 2 * DROP_PENALTY_US);
        let recovered = selector
            .observe(metrics.clone(), TransferClass::Metadata, DROP_DECAY_MS)
            .unwrap();
        assert_eq!(recovered.drop_penalty_us, 0);
        assert!(recovered.cost_us < initial.cost_us);

        let mut newer = metrics;
        newer.drop_count = 4;
        let renewed = selector
            .observe(newer.clone(), TransferClass::Metadata, DROP_DECAY_MS)
            .unwrap();
        assert_eq!(renewed.drop_penalty_us, 2 * DROP_PENALTY_US);
        let mut next = newer;
        next.drop_count = 5;
        let added = selector
            .observe(next, TransferClass::Metadata, DROP_DECAY_MS + 1)
            .unwrap();
        assert!(added.drop_penalty_us > renewed.drop_penalty_us);
    }

    #[test]
    fn hysteresis_dwell_priority_and_checkpoint_isolation() {
        let mut selector = RouteSelector::new();
        let active = endpoint(1);
        let mut active_metrics = sample(1, 10_000);
        active_metrics.explicit_priority = 5;
        active_metrics.isolation = Some(7);
        selector.set_active_endpoint(active, Some(7), 0);
        selector
            .observe(active_metrics.clone(), TransferClass::Metadata, 0)
            .unwrap();

        let challenger = endpoint(2);
        let mut alt = sample(2, 1_000);
        alt.explicit_priority = 1;
        selector.observe(alt.clone(), TransferClass::Metadata, 3_000).unwrap();
        let choice = selector
            .select(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 3_000, Some(7))
            .unwrap();
        assert_eq!(choice.endpoint, active, "lower explicit priority never overrides cost");
        assert!(!choice.switched);

        let mut peer = sample(2, 9_000);
        peer.explicit_priority = 5;
        peer.isolation = Some(8);
        selector.observe(peer, TransferClass::Metadata, 3_000).unwrap();
        let isolated = selector
            .select(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 3_000, Some(7))
            .unwrap();
        assert_eq!(isolated.endpoint, active, "different checkpoint isolation is never compared");

        let mut equal_priority = sample(2, 9_000);
        equal_priority.explicit_priority = 5;
        equal_priority.isolation = Some(7);
        selector
            .observe(equal_priority, TransferClass::Metadata, 3_000)
            .unwrap();
        let too_small = selector
            .select(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 3_000, Some(7))
            .unwrap();
        assert_eq!(too_small.endpoint, active, "less than 12.5% improvement holds route");

        let mut clearly_better = sample(2, 1_000);
        clearly_better.explicit_priority = 5;
        clearly_better.isolation = Some(7);
        selector
            .observe(clearly_better.clone(), TransferClass::Metadata, 3_000)
            .unwrap();
        let switched = selector
            .select(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 3_000, Some(7))
            .unwrap();
        assert_eq!(switched.endpoint, challenger);
        assert!(switched.switched);

        let mut better_active = sample(1, 100);
        better_active.explicit_priority = 5;
        better_active.isolation = Some(7);
        selector.observe(better_active.clone(), TransferClass::Metadata, 3_001).unwrap();
        let dwell_blocked = selector
            .select(TransferClass::Metadata, DEFAULT_COLD_PRIOR_BPS, 3_001, Some(7))
            .unwrap();
        assert_eq!(dwell_blocked.endpoint, challenger, "minimum dwell blocks immediate flap");
        let after_dwell = selector
            .select(
                TransferClass::Metadata,
                DEFAULT_COLD_PRIOR_BPS,
                3_000 + MIN_SWITCH_INTERVAL_MS,
                Some(7),
            )
            .unwrap();
        assert_eq!(after_dwell.endpoint, active);
        assert!(after_dwell.switched);

        // A degraded active route yields to a healthy candidate immediately.
        let mut degraded = sample(1, 1_000);
        degraded.explicit_priority = 5;
        degraded.isolation = Some(7);
        degraded.flags = ROUTE_FLAG_DEGRADED;
        selector
            .observe(degraded, TransferClass::Metadata, 3_000 + MIN_SWITCH_INTERVAL_MS)
            .unwrap();
        let mut healthy = sample(2, 9_000);
        healthy.explicit_priority = 5;
        healthy.isolation = Some(7);
        selector
            .observe(healthy, TransferClass::Metadata, 3_000 + MIN_SWITCH_INTERVAL_MS)
            .unwrap();
        let failover = selector
            .select(
                TransferClass::Metadata,
                DEFAULT_COLD_PRIOR_BPS,
                3_000 + MIN_SWITCH_INTERVAL_MS,
                Some(7),
            )
            .unwrap();
        assert_eq!(failover.endpoint, challenger);
        assert!(failover.switched);
    }
}
