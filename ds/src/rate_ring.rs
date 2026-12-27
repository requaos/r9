#![forbid(unsafe_code)]

//! Frozen M1.0 stub for the rate accumulator ring; implemented by M1.1.

use core::sync::atomic::{AtomicU32, AtomicU64};

pub const RING_BUCKETS: usize = 16;
pub const BUCKET_SHIFT_MS: u64 = 6;
pub const BUCKET_WIDTH_MS: u64 = 1 << BUCKET_SHIFT_MS;
pub const COMPLETED_WINDOW_BUCKETS: u64 = (RING_BUCKETS as u64) - 1;

#[repr(align(64))]
pub struct RateBucket {
    _seq: AtomicU64,
    _tick_plus_one: AtomicU64,
    _rx_bytes: AtomicU64,
    _tx_bytes: AtomicU64,
    _rtt_sum_us: AtomicU64,
    _rtt_samples: AtomicU32,
    _auth_drops: AtomicU32,
    _security_rejects: AtomicU32,
    _pad: u32,
}

impl RateBucket {
    pub const fn new() -> Self {
        Self {
            _seq: AtomicU64::new(0),
            _tick_plus_one: AtomicU64::new(0),
            _rx_bytes: AtomicU64::new(0),
            _tx_bytes: AtomicU64::new(0),
            _rtt_sum_us: AtomicU64::new(0),
            _rtt_samples: AtomicU32::new(0),
            _auth_drops: AtomicU32::new(0),
            _security_rejects: AtomicU32::new(0),
            _pad: 0,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct RateRingSnapshot {
    pub window_ms: u32,
    pub flags: u32,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub auth_drops_total: u64,
    pub recent_auth_drops: u32,
    pub security_rejects_total: u64,
}

pub struct RateAccumulatorRing {
    _buckets: [RateBucket; RING_BUCKETS],
}

impl RateAccumulatorRing {
    pub const fn new() -> Self {
        Self { _buckets: [const { RateBucket::new() }; RING_BUCKETS] }
    }
    pub fn record_rx(&self, _now_ms: u64, _bytes: usize) {}
    pub fn record_tx(&self, _now_ms: u64, _bytes: usize, _track_inflight: bool) {}
    pub fn retire_inflight(&self, _bytes: usize) {}
    pub fn record_rtt_us(&self, _now_ms: u64, _sample_us: u32) {}
    pub fn record_auth_drop(&self, _now_ms: u64) {}
    pub fn record_security_reject(&self, _now_ms: u64) {}
    pub fn set_flags(&self, _mask: u32) {}
    pub fn clear_flags(&self, _mask: u32) {}
    pub fn snapshot(&self, _now_ms: u64) -> RateRingSnapshot {
        RateRingSnapshot::default()
    }
}
