#![forbid(unsafe_code)]

//! Bounded lock-free sliding-window throughput and authenticated RTT/drop
//! telemetry ring for mesh connections (frozen M0.4 contract).
//!
//! Buckets use a short CAS writer claim and bounded retry seqlock readers.
//! Writers validate tick equality *under* the claim, so a delayed writer can
//! never contaminate a bucket recycled sixteen ticks later. CAS writers are
//! lock-free; readers have bounded time and never block.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

pub const RING_BUCKETS: usize = 16;
pub const BUCKET_SHIFT_MS: u64 = 6;
pub const BUCKET_WIDTH_MS: u64 = 1 << BUCKET_SHIFT_MS;
pub const COMPLETED_WINDOW_BUCKETS: u64 = (RING_BUCKETS as u64) - 1;
const MAX_SEQLOCK_PROBES: usize = 4;
const RECENT_DROP_WINDOW_BUCKETS: u64 = 15;
const MIN_RTT_EPOCH_TICKS: u64 = 256;

/// Cache-line-isolated 64-byte time bucket.
#[repr(align(64))]
pub struct RateBucket {
    /// Even = quiescent/readable; odd = writer claim held.
    seq: AtomicU64,
    /// 0 = never initialized, otherwise tick + 1 (so tick zero is valid).
    tick_plus_one: AtomicU64,
    rx_bytes: AtomicU64,
    tx_bytes: AtomicU64,
    rtt_sum_us: AtomicU64,
    rtt_samples: AtomicU32,
    auth_drops: AtomicU32,
    security_rejects: AtomicU32,
    _pad: u32,
}

const _: () = assert!(core::mem::size_of::<RateBucket>() == 64);
const _: () = assert!(core::mem::align_of::<RateBucket>() == 64);

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct BucketRead {
    tick: u64,
    rx: u64,
    tx: u64,
    auth_drops: u32,
}

impl RateBucket {
    pub const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            tick_plus_one: AtomicU64::new(0),
            rx_bytes: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            rtt_sum_us: AtomicU64::new(0),
            rtt_samples: AtomicU32::new(0),
            auth_drops: AtomicU32::new(0),
            security_rejects: AtomicU32::new(0),
            _pad: 0,
        }
    }

    /// Runs `update` under the bucket writer claim for `target_tick`.
    /// Returns `None` for a stale/backward writer, which must not mutate.
    fn with_writer<R>(&self, target_tick: u64, update: impl FnOnce(&Self) -> R) -> Option<R> {
        let target_plus_one = target_tick.checked_add(1)?;
        loop {
            let s = self.seq.load(Ordering::Acquire);
            if (s & 1) != 0 {
                core::hint::spin_loop();
                continue;
            }
            if self
                .seq
                .compare_exchange_weak(s, s + 1, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                continue;
            }
            let observed = self.tick_plus_one.load(Ordering::Relaxed);
            if observed != 0 && observed - 1 > target_tick {
                self.seq.store(s + 2, Ordering::Release);
                return None;
            }
            if observed != target_plus_one {
                self.rx_bytes.store(0, Ordering::Relaxed);
                self.tx_bytes.store(0, Ordering::Relaxed);
                self.rtt_sum_us.store(0, Ordering::Relaxed);
                self.rtt_samples.store(0, Ordering::Relaxed);
                self.auth_drops.store(0, Ordering::Relaxed);
                self.security_rejects.store(0, Ordering::Relaxed);
                self.tick_plus_one.store(target_plus_one, Ordering::Relaxed);
            }
            let result = update(self);
            self.seq.store(s + 2, Ordering::Release);
            return Some(result);
        }
    }

    fn read_coherent(&self) -> Option<BucketRead> {
        for _ in 0..MAX_SEQLOCK_PROBES {
            let s1 = self.seq.load(Ordering::Acquire);
            if (s1 & 1) != 0 {
                core::hint::spin_loop();
                continue;
            }
            let tick_plus_one = self.tick_plus_one.load(Ordering::Relaxed);
            let rx = self.rx_bytes.load(Ordering::Relaxed);
            let tx = self.tx_bytes.load(Ordering::Relaxed);
            let auth_drops = self.auth_drops.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            let s2 = self.seq.load(Ordering::Relaxed);
            if s1 == s2 {
                if tick_plus_one == 0 {
                    return None;
                }
                return Some(BucketRead { tick: tick_plus_one - 1, rx, tx, auth_drops });
            }
        }
        None
    }
}

/// Coherent completed-window snapshot plus explicitly approximate live metrics.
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

impl RateRingSnapshot {
    /// Saturated narrow drop count for R9MS v1.
    pub const fn drop_count_u32(&self) -> u32 {
        if self.auth_drops_total > u32::MAX as u64 {
            u32::MAX
        } else {
            self.auth_drops_total as u32
        }
    }
}

#[repr(align(64))]
pub struct RateAccumulatorRing {
    buckets: [RateBucket; RING_BUCKETS],
    total_rx_bytes: AtomicU64,
    total_tx_bytes: AtomicU64,
    packed_rtt_state: AtomicU64,
    packed_min_rtt: AtomicU64,
    inflight_bytes: AtomicU32,
    auth_drops_total: AtomicU64,
    security_rejects_total: AtomicU64,
    state_flags: AtomicU32,
}

fn saturating_add_u64(atom: &AtomicU64, value: u64) {
    let _ = atom.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
        Some(cur.saturating_add(value))
    });
}

fn saturating_add_u32(atom: &AtomicU32, value: u32) {
    let _ = atom.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
        Some(cur.saturating_add(value))
    });
}

impl RateAccumulatorRing {
    pub const fn new() -> Self {
        Self {
            buckets: [const { RateBucket::new() }; RING_BUCKETS],
            total_rx_bytes: AtomicU64::new(0),
            total_tx_bytes: AtomicU64::new(0),
            packed_rtt_state: AtomicU64::new(0),
            packed_min_rtt: AtomicU64::new(0),
            inflight_bytes: AtomicU32::new(0),
            auth_drops_total: AtomicU64::new(0),
            security_rejects_total: AtomicU64::new(0),
            state_flags: AtomicU32::new(0),
        }
    }

    #[inline]
    fn bucket_for(&self, tick: u64) -> &RateBucket {
        &self.buckets[(tick as usize) & (RING_BUCKETS - 1)]
    }

    pub fn record_rx(&self, now_ms: u64, bytes: usize) {
        let b = bytes as u64;
        saturating_add_u64(&self.total_rx_bytes, b);
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let _ = self.bucket_for(tick).with_writer(tick, |bucket| {
            let next = bucket.rx_bytes.load(Ordering::Relaxed).saturating_add(b);
            bucket.rx_bytes.store(next, Ordering::Relaxed);
        });
    }

    pub fn record_tx(&self, now_ms: u64, bytes: usize, track_inflight: bool) {
        let b = bytes as u64;
        saturating_add_u64(&self.total_tx_bytes, b);
        if track_inflight {
            let add = bytes.min(u32::MAX as usize) as u32;
            saturating_add_u32(&self.inflight_bytes, add);
        }
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let _ = self.bucket_for(tick).with_writer(tick, |bucket| {
            let next = bucket.tx_bytes.load(Ordering::Relaxed).saturating_add(b);
            bucket.tx_bytes.store(next, Ordering::Relaxed);
        });
    }

    pub fn retire_inflight(&self, bytes: usize) {
        let sub = bytes.min(u32::MAX as usize) as u32;
        let _ = self.inflight_bytes.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
            Some(cur.saturating_sub(sub))
        });
    }

    pub fn record_rtt_us(&self, now_ms: u64, sample_us: u32) {
        let clamped = sample_us.max(1);
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let _ = self.bucket_for(tick).with_writer(tick, |bucket| {
            let sum = bucket.rtt_sum_us.load(Ordering::Relaxed).saturating_add(clamped as u64);
            bucket.rtt_sum_us.store(sum, Ordering::Relaxed);
            saturating_add_u32(&bucket.rtt_samples, 1);
        });
        let _ = self.packed_rtt_state.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |packed| {
                let prev_srtt = (packed >> 32) as u32;
                let prev_var = (packed & 0xFFFF_FFFF) as u32;
                let (next_srtt, next_var) = if prev_srtt == 0 {
                    (clamped, (clamped / 2).max(1))
                } else {
                    let diff = prev_srtt.abs_diff(clamped);
                    let var = ((prev_var as u64 * 3 + diff as u64) >> 2).max(1) as u32;
                    let srtt = ((prev_srtt as u64 * 7 + clamped as u64) >> 3).max(1) as u32;
                    (srtt, var)
                };
                Some(((next_srtt as u64) << 32) | next_var as u64)
            },
        );
        let epoch = ((tick / MIN_RTT_EPOCH_TICKS) & 0xFFFF_FFFF) as u32;
        let _ = self.packed_min_rtt.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |packed| {
                let cur_epoch = (packed >> 32) as u32;
                let cur_min = (packed & 0xFFFF_FFFF) as u32;
                let next_min = if cur_epoch != epoch || cur_min == 0 || clamped < cur_min {
                    clamped
                } else {
                    cur_min
                };
                Some(((epoch as u64) << 32) | next_min as u64)
            },
        );
    }

    /// Records an authenticated deadline/loss drop (participates in congestion).
    pub fn record_auth_drop(&self, now_ms: u64) {
        saturating_add_u64(&self.auth_drops_total, 1);
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let _ = self.bucket_for(tick).with_writer(tick, |bucket| {
            saturating_add_u32(&bucket.auth_drops, 1);
        });
    }

    /// Compatibility alias: authenticated drop.
    pub fn record_drop(&self, now_ms: u64) {
        self.record_auth_drop(now_ms);
    }

    /// Records a MAC/replay/route-header rejection (never participates in congestion).
    pub fn record_security_reject(&self, now_ms: u64) {
        saturating_add_u64(&self.security_rejects_total, 1);
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let _ = self.bucket_for(tick).with_writer(tick, |bucket| {
            saturating_add_u32(&bucket.security_rejects, 1);
        });
    }

    pub fn set_flags(&self, mask: u32) {
        self.state_flags.fetch_or(mask, Ordering::Relaxed);
    }

    pub fn clear_flags(&self, mask: u32) {
        self.state_flags.fetch_and(!mask, Ordering::Relaxed);
    }

    pub fn flags(&self) -> u32 {
        self.state_flags.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self, now_ms: u64) -> RateRingSnapshot {
        let current_tick = now_ms >> BUCKET_SHIFT_MS;
        let oldest_completed_tick = current_tick.saturating_sub(COMPLETED_WINDOW_BUCKETS);
        let drop_window_start = current_tick.saturating_sub(RECENT_DROP_WINDOW_BUCKETS - 1);

        let mut completed_rx: u64 = 0;
        let mut completed_tx: u64 = 0;
        let mut active_rx: u64 = 0;
        let mut active_tx: u64 = 0;
        let mut oldest_active_completed: Option<u64> = None;
        let mut recent_auth_drops: u64 = 0;

        for bucket in &self.buckets {
            let Some(read) = bucket.read_coherent() else {
                continue;
            };
            if read.tick > current_tick {
                continue;
            }
            if read.tick == current_tick {
                active_rx = active_rx.saturating_add(read.rx);
                active_tx = active_tx.saturating_add(read.tx);
            } else if read.tick >= oldest_completed_tick {
                completed_rx = completed_rx.saturating_add(read.rx);
                completed_tx = completed_tx.saturating_add(read.tx);
                if read.rx != 0 || read.tx != 0 {
                    oldest_active_completed = Some(
                        oldest_active_completed
                            .map_or(read.tick, |old| old.min(read.tick)),
                    );
                }
            }
            if read.tick >= drop_window_start {
                recent_auth_drops = recent_auth_drops.saturating_add(read.auth_drops as u64);
            }
        }

        let active_elapsed_ms = ((now_ms & (BUCKET_WIDTH_MS - 1)) + 1).max(16) as u64;
        let completed_window_ms = oldest_active_completed
            .map(|oldest| {
                (current_tick.saturating_sub(oldest).min(COMPLETED_WINDOW_BUCKETS)
                    * BUCKET_WIDTH_MS) as u32
            })
            .unwrap_or(0);

        let has_completed = completed_rx != 0 || completed_tx != 0;
        let has_active = active_rx != 0 || active_tx != 0;
        let window_ms = if has_completed {
            completed_window_ms
        } else if has_active {
            active_elapsed_ms as u32
        } else {
            0
        };

        let completed_den = window_ms.max(1) as u64;
        let (rx_bps, tx_bps) = if has_completed {
            let rx = if completed_rx != 0 {
                completed_rx.saturating_mul(1_000) / completed_den
            } else if active_rx != 0 {
                active_rx.saturating_mul(1_000) / active_elapsed_ms
            } else {
                0
            };
            let tx = if completed_tx != 0 {
                completed_tx.saturating_mul(1_000) / completed_den
            } else if active_tx != 0 {
                active_tx.saturating_mul(1_000) / active_elapsed_ms
            } else {
                0
            };
            (rx, tx)
        } else if has_active {
            (
                active_rx.saturating_mul(1_000) / active_elapsed_ms,
                active_tx.saturating_mul(1_000) / active_elapsed_ms,
            )
        } else {
            (0, 0)
        };

        let packed_rtt = self.packed_rtt_state.load(Ordering::Acquire);
        let srtt_us = (packed_rtt >> 32) as u32;
        let rttvar_us = (packed_rtt & 0xFFFF_FFFF) as u32;
        let packed_min = self.packed_min_rtt.load(Ordering::Acquire);
        let min_epoch = (packed_min >> 32) as u32;
        let current_epoch = ((current_tick / MIN_RTT_EPOCH_TICKS) & 0xFFFF_FFFF) as u32;
        let min_rtt_us = if min_epoch == current_epoch {
            (packed_min & 0xFFFF_FFFF) as u32
        } else {
            0
        };

        RateRingSnapshot {
            window_ms,
            flags: self.state_flags.load(Ordering::Relaxed),
            rx_bytes_per_sec: rx_bps,
            tx_bytes_per_sec: tx_bps,
            total_rx_bytes: self.total_rx_bytes.load(Ordering::Relaxed),
            total_tx_bytes: self.total_tx_bytes.load(Ordering::Relaxed),
            srtt_us,
            rttvar_us,
            min_rtt_us,
            inflight_bytes: self.inflight_bytes.load(Ordering::Relaxed),
            auth_drops_total: self.auth_drops_total.load(Ordering::Relaxed),
            recent_auth_drops: recent_auth_drops.min(u32::MAX as u64) as u32,
            security_rejects_total: self.security_rejects_total.load(Ordering::Relaxed),
        }
    }
}

impl Default for RateAccumulatorRing {
    fn default() -> Self {
        Self::new()
    }
}
