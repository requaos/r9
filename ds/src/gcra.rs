#![forbid(unsafe_code)]

//! Frozen M1.0 stub for shared feedback and GCRA; implemented by M2.1.

use crate::rate_ring::RateRingSnapshot;

pub const FP10_ONE: u32 = 1024;
pub const FP10_MIN_FLOOR: u32 = 51;
pub const FP10_MAX_ELASTIC: u32 = 2048;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CongestionRegime {
    Nominal,
    ElasticHeadroom,
    MildQueueing,
    HeavyCongestion,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RateDecision {
    Allowed,
    Pace { wait_ns: u64 },
    Throttle { retry_after_ns: u64 },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClassFeedbackScales {
    pub base_fp10: [u16; 4],
    pub elastic_fp10: [u16; 4],
    pub heavy_congestion: bool,
    pub regime: CongestionRegime,
}

impl ClassFeedbackScales {
    pub const fn nominal() -> Self {
        Self {
            base_fp10: [1024; 4],
            elastic_fp10: [1024; 4],
            heavy_congestion: false,
            regime: CongestionRegime::Nominal,
        }
    }
    pub fn scale_rate(&self, base_rate: u64, _qos_class: u8, _elastic: bool) -> u64 {
        base_rate
    }
}

pub fn encode_anon_q8(_fp10: u16) -> u8 {
    255
}

pub fn compute_feedback_scales(
    _snap: &RateRingSnapshot,
    _recent_window_drops: u32,
) -> ClassFeedbackScales {
    ClassFeedbackScales::nominal()
}

pub struct GcraReservation;
impl GcraReservation {
    pub fn commit(self) {}
    pub fn cancel(self, _now_ns: u64) {}
}

pub struct GcraMeter {
    _tat_ns: u64,
}

impl GcraMeter {
    pub const fn new() -> Self {
        Self { _tat_ns: 0 }
    }
    pub fn peek_tat_ns(&self) -> u64 {
        self._tat_ns
    }
    pub fn charge(
        &self,
        _now_ns: u64,
        _cost: u64,
        _eff_rate: u64,
        _burst_units: u64,
        _max_pace_ns: u64,
    ) -> RateDecision {
        RateDecision::Throttle { retry_after_ns: 0 }
    }
    pub fn reserve(
        &self,
        _now_ns: u64,
        _cost: u64,
        _eff_rate: u64,
        _burst_units: u64,
        _max_pace_ns: u64,
    ) -> (RateDecision, Option<GcraReservation>) {
        (RateDecision::Allowed, None)
    }
    pub fn rebase_debt(&self, _now_ns: u64, _old_rate: u64, _new_rate: u64) {}
    pub fn reset_if_idle(&self, _now_ns: u64) -> bool {
        false
    }
}

pub struct CachedFeedbackCell;
impl CachedFeedbackCell {
    pub const fn new() -> Self {
        Self
    }
    pub fn load_or_refresh<F>(&self, _now_ms: u64, _snapshot_fn: F) -> ClassFeedbackScales
    where
        F: FnOnce(u64) -> RateRingSnapshot,
    {
        ClassFeedbackScales::nominal()
    }
    pub fn published_generation(&self) -> u64 {
        0
    }
    pub fn diagnostic_scavenger_scale_q8(&self) -> u8 {
        255
    }
}
