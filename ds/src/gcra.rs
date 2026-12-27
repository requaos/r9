#![forbid(unsafe_code)]

//! Shared fixed-point feedback curve, coherent cached feedback publication,
//! lock-free GCRA meters, and four-class inspector reconstruction.

use core::sync::atomic::{AtomicU64, Ordering, fence};

use crate::rate_ring::{BUCKET_SHIFT_MS, RateRingSnapshot};

pub const FP10_ONE: u32 = 1024;
pub const FP10_MIN_FLOOR: u32 = 51;
pub const FP10_MAX_ELASTIC: u32 = 2048;
pub const FEEDBACK_ALGORITHM_VERSION: u16 = 1;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CongestionRegime {
    Nominal = 0,
    ElasticHeadroom = 1,
    MildQueueing = 2,
    HeavyCongestion = 3,
}

impl CongestionRegime {
    const fn from_index(index: u8) -> Self {
        match index & 3 {
            0 => Self::Nominal,
            1 => Self::ElasticHeadroom,
            2 => Self::MildQueueing,
            _ => Self::HeavyCongestion,
        }
    }

    const fn index(self) -> u8 {
        self as u8
    }

    const fn severity(self) -> u8 {
        match self {
            Self::Nominal | Self::ElasticHeadroom => 0,
            Self::MildQueueing => 1,
            Self::HeavyCongestion => 2,
        }
    }

    const fn max_severity(self, other: Self) -> Self {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }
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

    #[inline]
    pub fn scale_rate(&self, base_rate: u64, qos_class: u8, elastic: bool) -> u64 {
        if base_rate == 0 || base_rate == u64::MAX {
            return base_rate;
        }
        let idx = (qos_class.min(3)) as usize;
        let mult = if elastic {
            self.elastic_fp10[idx] as u128
        } else {
            self.base_fp10[idx] as u128
        };
        let scaled = ((base_rate as u128) * mult) >> 10;
        scaled.max(1).min(u64::MAX as u128) as u64
    }

    pub const fn shaping_active(&self) -> bool {
        let mut i = 0;
        while i < 4 {
            if self.base_fp10[i] < FP10_ONE as u16 || self.elastic_fp10[i] < FP10_ONE as u16 {
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn anon_scale_q8(&self) -> u8 {
        encode_anon_q8(self.base_fp10[3])
    }
}

/// Nearest, ties-up Q8 encoding of the server Anon anchor.
pub fn encode_anon_q8(fp10: u16) -> u8 {
    let value = ((fp10 as u32) * 255 + 512) / 1024;
    value.min(255) as u8
}

#[inline]
fn lerp_down_u16(start: u32, end: u32, pos: u32, span: u32) -> u16 {
    if pos >= span || span == 0 {
        return end as u16;
    }
    let delta = start.saturating_sub(end) as u64;
    let drop = delta.saturating_mul(pos as u64) / span as u64;
    start.saturating_sub(drop.min(u32::MAX as u64) as u32) as u16
}

fn clamp_u32_wide(value: u128) -> u32 {
    value.min(u32::MAX as u128) as u32
}

fn clamp_u64_wide(value: u128) -> u64 {
    value.min(u64::MAX as u128) as u64
}

/// Shared pure four-class curve. `server_shaping_active` suppresses elastic
/// borrowing during client reconciliation; the server publisher passes false.
pub fn compute_feedback_scales_with(
    snap: &RateRingSnapshot,
    recent_window_drops: u32,
    server_shaping_active: bool,
) -> ClassFeedbackScales {
    if snap.srtt_us == 0 {
        if recent_window_drops > 0 {
            let base = [1024, 665, 256, 51];
            return ClassFeedbackScales {
                base_fp10: base,
                elastic_fp10: base,
                heavy_congestion: true,
                regime: CongestionRegime::HeavyCongestion,
            };
        }
        return ClassFeedbackScales::nominal();
    }

    let min_rtt = snap.min_rtt_us.max(125) as u128;
    let srtt = snap.srtt_us.max(125) as u128;
    let rttvar = snap.rttvar_us as u128;
    let q_fp10 = clamp_u32_wide(srtt.saturating_mul(1024) / min_rtt);
    let j_fp10 = clamp_u32_wide(rttvar.saturating_mul(1024) / srtt);

    let peak_bps = snap.rx_bytes_per_sec.max(snap.tx_bytes_per_sec) as u128;
    let min_eff = (snap.min_rtt_us.max(250)) as u128;
    let bdp = clamp_u64_wide(peak_bps.saturating_mul(min_eff) / 1_000_000).max(16_384);
    let under_bdp = (snap.inflight_bytes as u128) <= bdp as u128;

    if q_fp10 > 1638 || recent_window_drops > 0 {
        let pos = q_fp10.saturating_sub(1638);
        let (c1, c2, c3) = if recent_window_drops > 0 {
            (665, 256, 51)
        } else {
            (
                lerp_down_u16(1024, 665, pos, 614),
                lerp_down_u16(768, 256, pos, 614),
                lerp_down_u16(154, 51, pos, 614),
            )
        };
        let base = [1024, c1, c2, c3];
        return ClassFeedbackScales {
            base_fp10: base,
            elastic_fp10: base,
            heavy_congestion: true,
            regime: CongestionRegime::HeavyCongestion,
        };
    }

    if q_fp10 > 1280 || j_fp10 > 358 {
        let pos = if q_fp10 > 1280 {
            q_fp10 - 1280
        } else {
            (j_fp10 - 358).min(358)
        };
        let c2 = lerp_down_u16(1024, 768, pos, 358);
        let c3 = lerp_down_u16(1024, 154, pos, 358);
        let base = [1024, 1024, c2, c3];
        return ClassFeedbackScales {
            base_fp10: base,
            elastic_fp10: base,
            heavy_congestion: false,
            regime: CongestionRegime::MildQueueing,
        };
    }

    if q_fp10 <= 1177 && j_fp10 <= 256 && under_bdp && !server_shaping_active {
        return ClassFeedbackScales {
            base_fp10: [1024; 4],
            elastic_fp10: [1024, FP10_MAX_ELASTIC as u16, 1536, 1024],
            heavy_congestion: false,
            regime: CongestionRegime::ElasticHeadroom,
        };
    }

    let pos = q_fp10.saturating_sub(1177);
    let elastic_ok = under_bdp && j_fp10 <= 256 && !server_shaping_active;
    let e1 = if elastic_ok { lerp_down_u16(FP10_MAX_ELASTIC, 1024, pos, 103) } else { 1024 };
    let e2 = if elastic_ok { lerp_down_u16(1536, 1024, pos, 103) } else { 1024 };
    let regime = if e1 > 1024 {
        CongestionRegime::ElasticHeadroom
    } else {
        CongestionRegime::Nominal
    };
    ClassFeedbackScales {
        base_fp10: [1024; 4],
        elastic_fp10: [1024, e1, e2, 1024],
        heavy_congestion: false,
        regime,
    }
}

pub fn compute_feedback_scales(
    snap: &RateRingSnapshot,
    recent_window_drops: u32,
) -> ClassFeedbackScales {
    compute_feedback_scales_with(snap, recent_window_drops, false)
}

const fn pack_fp10(values: [u16; 4]) -> u64 {
    (values[0] as u64)
        | ((values[1] as u64) << 16)
        | ((values[2] as u64) << 32)
        | ((values[3] as u64) << 48)
}

fn unpack_fp10(packed: u64) -> [u16; 4] {
    [
        (packed & 0xFFFF) as u16,
        ((packed >> 16) & 0xFFFF) as u16,
        ((packed >> 32) & 0xFFFF) as u16,
        ((packed >> 48) & 0xFFFF) as u16,
    ]
}

/// One immutable publication slot for [`CachedFeedbackCell`].
struct FeedbackSlot {
    base: AtomicU64,
    elastic: AtomicU64,
    meta: AtomicU64,
    tick: AtomicU64,
    generation: AtomicU64,
    prev_drops: AtomicU64,
}

impl FeedbackSlot {
    const fn nominal() -> Self {
        let ones = pack_fp10([1024; 4]);
        Self {
            base: AtomicU64::new(ones),
            elastic: AtomicU64::new(ones),
            meta: AtomicU64::new((255u64) << 8),
            tick: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            prev_drops: AtomicU64::new(0),
        }
    }
}

/// Coherent versioned feedback cache. Publication writes one inactive slot
/// and flips an atomic generation descriptor; stale/in-progress refreshes
/// return the previous publication without blocking.
pub struct CachedFeedbackCell {
    slots: [FeedbackSlot; 2],
    active: AtomicU64,
    gate: AtomicU64,
}

const MAX_FEEDBACK_READ_RETRIES: usize = 8;

impl CachedFeedbackCell {
    pub const fn new() -> Self {
        Self {
            slots: [const { FeedbackSlot::nominal() }; 2],
            active: AtomicU64::new(0),
            gate: AtomicU64::new(0),
        }
    }

    fn read_current_raw(&self) -> ([u16; 4], [u16; 4], u64) {
        for _ in 0..MAX_FEEDBACK_READ_RETRIES {
            let active = self.active.load(Ordering::Acquire);
            let idx = (active & 1) as usize;
            let generation = active >> 1;
            let slot = &self.slots[idx];
            let base = slot.base.load(Ordering::Relaxed);
            let elastic = slot.elastic.load(Ordering::Relaxed);
            let meta = slot.meta.load(Ordering::Relaxed);
            let slot_gen = slot.generation.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if self.active.load(Ordering::Relaxed) == active && slot_gen == generation {
                return (unpack_fp10(base), unpack_fp10(elastic), meta);
            }
        }
        ([1024; 4], [1024; 4], (255u64) << 8)
    }

    pub fn read_current(&self) -> ClassFeedbackScales {
        let (base_fp10, elastic_fp10, meta) = self.read_current_raw();
        let heavy_congestion = (meta & 1) != 0;
        let regime = CongestionRegime::from_index(((meta >> 2) & 3) as u8);
        ClassFeedbackScales { base_fp10, elastic_fp10, heavy_congestion, regime }
    }

    pub fn load_or_refresh<F>(&self, now_ms: u64, snapshot_fn: F) -> ClassFeedbackScales
    where
        F: FnOnce(u64) -> RateRingSnapshot,
    {
        let tick = now_ms >> BUCKET_SHIFT_MS;
        if tick == u64::MAX {
            return self.read_current();
        }
        let mut gate = self.gate.load(Ordering::Acquire);
        loop {
            if (gate & 1) != 0 {
                return self.read_current();
            }
            if gate != 0 {
                let published_tick = (gate >> 1).saturating_sub(1);
                if tick <= published_tick {
                    return self.read_current();
                }
            }
            let claim = ((tick + 1) << 1) | 1;
            match self.gate.compare_exchange_weak(
                gate,
                claim,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => gate = actual,
            }
        }

        let active = self.active.load(Ordering::Acquire);
        let current_idx = (active & 1) as usize;
        let generation = active >> 1;
        let next_idx = current_idx ^ 1;
        let previous_drops = self.slots[current_idx].prev_drops.load(Ordering::Relaxed);
        let snap = snapshot_fn(now_ms);
        let delta = snap.auth_drops_total.saturating_sub(previous_drops).min(u32::MAX as u64) as u32;
        let scales = compute_feedback_scales_with(&snap, delta, false);
        let q8 = encode_anon_q8(scales.base_fp10[3]);
        let shaping = scales.shaping_active();
        let next_generation = generation + 1;
        let slot = &self.slots[next_idx];
        slot.base.store(pack_fp10(scales.base_fp10), Ordering::Relaxed);
        slot.elastic.store(pack_fp10(scales.elastic_fp10), Ordering::Relaxed);
        let meta = (scales.heavy_congestion as u64)
            | ((shaping as u64) << 1)
            | ((scales.regime.index() as u64) << 2)
            | ((q8 as u64) << 8);
        slot.meta.store(meta, Ordering::Relaxed);
        slot.tick.store(tick, Ordering::Relaxed);
        slot.generation.store(next_generation, Ordering::Relaxed);
        slot.prev_drops.store(snap.auth_drops_total, Ordering::Relaxed);
        self.active
            .store((next_generation << 1) | next_idx as u64, Ordering::Release);
        self.gate.store((tick + 1) << 1, Ordering::Release);
        scales
    }

    pub fn published_generation(&self) -> u64 {
        self.active.load(Ordering::Acquire) >> 1
    }

    pub fn published_tick(&self) -> Option<u64> {
        let gate = self.gate.load(Ordering::Acquire);
        if gate == 0 || (gate & 1) != 0 {
            None
        } else {
            Some((gate >> 1) - 1)
        }
    }

    pub fn diagnostic_scavenger_scale_q8(&self) -> u8 {
        let (_, _, meta) = self.read_current_raw();
        ((meta >> 8) & 0xFF) as u8
    }

    pub fn shaping_active(&self) -> bool {
        let (_, _, meta) = self.read_current_raw();
        (meta & 2) != 0
    }
}

impl Default for CachedFeedbackCell {
    fn default() -> Self {
        Self::new()
    }
}

/// A GCRA reservation token; consuming it exactly once commits or cancels debt.
pub struct GcraReservation<'a> {
    meter: &'a GcraMeter,
    delta_ns: u64,
    _installed_tat: u64,
}

impl GcraReservation<'_> {
    pub fn commit(self) {}

    pub fn cancel(self, now_ns: u64) {
        self.meter.cancel_reserved(self.delta_ns, now_ns);
    }

    pub const fn delta_ns(&self) -> u64 {
        self.delta_ns
    }
}

/// Lock-free 8-byte GCRA TAT meter. CAS retry is lock-free, not wait-free.
#[repr(align(8))]
pub struct GcraMeter {
    tat_ns: AtomicU64,
}

fn gcras_inc_ns(cost: u64, rate_per_sec: u64) -> u64 {
    if cost == 0 {
        return 0;
    }
    let numerator = (cost as u128).saturating_mul(1_000_000_000u128);
    let value = numerator / (rate_per_sec as u128);
    value.max(1).min(u64::MAX as u128) as u64
}

/// Public wide cost-to-time helper shared with quota reconciliation.
pub fn gcra_increment_ns(cost: u64, rate_per_sec: u64) -> u64 {
    if rate_per_sec == 0 || rate_per_sec == u64::MAX {
        0
    } else {
        gcras_inc_ns(cost, rate_per_sec)
    }
}

fn gcras_tau_ns(burst: u64, rate_per_sec: u64) -> u64 {
    let numerator = (burst as u128).saturating_mul(1_000_000_000u128);
    (numerator / (rate_per_sec as u128)).min(u64::MAX as u128) as u64
}

impl GcraMeter {
    pub const fn new() -> Self {
        Self { tat_ns: AtomicU64::new(0) }
    }

    pub fn peek_tat_ns(&self) -> u64 {
        self.tat_ns.load(Ordering::Relaxed)
    }

    pub fn charge(
        &self,
        now_ns: u64,
        cost: u64,
        effective_rate_per_sec: u64,
        burst_units: u64,
        max_pace_ns: u64,
    ) -> RateDecision {
        let (decision, reservation) = self.reserve(
            now_ns,
            cost,
            effective_rate_per_sec,
            burst_units,
            max_pace_ns,
        );
        if let Some(token) = reservation {
            token.commit();
        }
        decision
    }

    pub fn reserve<'a>(
        &'a self,
        now_ns: u64,
        cost: u64,
        effective_rate_per_sec: u64,
        burst_units: u64,
        max_pace_ns: u64,
    ) -> (RateDecision, Option<GcraReservation<'a>>) {
        if cost == 0 || effective_rate_per_sec == u64::MAX {
            return (RateDecision::Allowed, None);
        }
        if effective_rate_per_sec == 0 || burst_units == 0 {
            return (RateDecision::Throttle { retry_after_ns: u64::MAX }, None);
        }
        if cost > burst_units {
            let retry = gcras_inc_ns(cost, effective_rate_per_sec);
            return (RateDecision::Throttle { retry_after_ns: retry }, None);
        }
        let inc_ns = gcras_inc_ns(cost, effective_rate_per_sec);
        let tau_ns = gcras_tau_ns(burst_units, effective_rate_per_sec);
        let mut prev = self.tat_ns.load(Ordering::Relaxed);
        loop {
            let base = prev.max(now_ns) as u128;
            let next_wide = base + inc_ns as u128;
            if next_wide > u64::MAX as u128 {
                return (RateDecision::Throttle { retry_after_ns: u64::MAX }, None);
            }
            let next = next_wide as u64;
            let allow_at = next_wide.saturating_sub(tau_ns as u128);
            let decision = if allow_at <= now_ns as u128 {
                RateDecision::Allowed
            } else {
                let wait = allow_at - now_ns as u128;
                if wait > max_pace_ns as u128 {
                    return (
                        RateDecision::Throttle {
                            retry_after_ns: wait.min(u64::MAX as u128) as u64,
                        },
                        None,
                    );
                }
                RateDecision::Pace { wait_ns: wait as u64 }
            };
            match self.tat_ns.compare_exchange_weak(
                prev,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    let token = GcraReservation {
                        meter: self,
                        delta_ns: inc_ns,
                        _installed_tat: next,
                    };
                    return (decision, Some(token));
                }
                Err(actual) => prev = actual,
            }
        }
    }

    /// Explicit rollback for a committed reservation delta (receipt path).
    pub fn cancel_committed(&self, now_ns: u64, delta_ns: u64) {
        self.cancel_reserved(delta_ns, now_ns);
    }

    fn cancel_reserved(&self, delta_ns: u64, now_ns: u64) {
        let mut cur = self.tat_ns.load(Ordering::Relaxed);
        loop {
            if cur <= now_ns {
                return;
            }
            let next = cur.saturating_sub(delta_ns).max(now_ns);
            match self.tat_ns.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Preserves outstanding byte debt across a live rate change.
    pub fn rebase_debt(&self, now_ns: u64, old_rate: u64, new_rate: u64) {
        if old_rate == u64::MAX || new_rate == u64::MAX {
            let mut cur = self.tat_ns.load(Ordering::Relaxed);
            while cur > now_ns {
                match self.tat_ns.compare_exchange_weak(
                    cur,
                    now_ns,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => return,
                    Err(actual) => cur = actual,
                }
            }
            return;
        }
        if old_rate == 0 || new_rate == 0 {
            return;
        }
        let mut cur = self.tat_ns.load(Ordering::Relaxed);
        loop {
            if cur <= now_ns {
                return;
            }
            let debt = (cur - now_ns) as u128;
            let scaled = debt
                .saturating_mul(old_rate as u128)
                .saturating_add(new_rate as u128 - 1)
                / (new_rate as u128);
            let next_wide = now_ns as u128 + scaled;
            let next = next_wide.min(u64::MAX as u128) as u64;
            match self.tat_ns.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn reset_if_idle(&self, now_ns: u64) -> bool {
        let mut cur = self.tat_ns.load(Ordering::Relaxed);
        loop {
            if cur > now_ns {
                return false;
            }
            if cur == 0 {
                return true;
            }
            match self.tat_ns.compare_exchange_weak(
                cur,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Default for GcraMeter {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ReconstructionProvenance {
    Synchronized,
    ColdAnchored,
    UnknownDrops,
    Stale,
    ConservativeAnchor,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FourClassInspectorMultipliers {
    pub regime: CongestionRegime,
    pub base_fp10: [u16; 4],
    pub elastic_fp10: [u16; 4],
    pub member_metadata_fp10: u16,
    pub wire_feedback_scale_q8: u8,
    pub server_shaping_active: bool,
    pub provenance: ReconstructionProvenance,
}

pub struct R9msReconstructionInputs {
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub inflight_bytes: u32,
    pub drop_count: u32,
    pub prev_drop_count: Option<u32>,
    pub state_flags: u16,
    pub wire_feedback_scale_q8: u8,
    pub stale: bool,
}

fn conservative_anchor_from_q8(q8: u8) -> (CongestionRegime, [u16; 4]) {
    if q8 < 38 {
        (CongestionRegime::HeavyCongestion, [1024, 665, 256, 51])
    } else if q8 < 255 {
        (CongestionRegime::MildQueueing, [1024, 1024, 768, 154])
    } else {
        (CongestionRegime::Nominal, [1024; 4])
    }
}

/// R9MS v1 deterministic reconstruction with explicit conservative provenance.
/// Never claims bit-exact live server reconstruction; see coherent feedback.
pub fn reconstruct_r9ms_v1(
    inputs: &R9msReconstructionInputs,
) -> FourClassInspectorMultipliers {
    let server_shaping_active = (inputs.state_flags & 0x0010) != 0
        || inputs.wire_feedback_scale_q8 < 255;
    let q8 = inputs.wire_feedback_scale_q8;
    if inputs.stale {
        let scales = compute_feedback_scales_with(
            &RateRingSnapshot {
                window_ms: 960,
                flags: 0,
                rx_bytes_per_sec: inputs.rx_bps,
                tx_bytes_per_sec: inputs.tx_bps,
                total_rx_bytes: 0,
                total_tx_bytes: 0,
                srtt_us: inputs.srtt_us,
                rttvar_us: inputs.rttvar_us,
                min_rtt_us: inputs.min_rtt_us,
                inflight_bytes: inputs.inflight_bytes,
                auth_drops_total: inputs.drop_count as u64,
                recent_auth_drops: 0,
                security_rejects_total: 0,
            },
            0,
            server_shaping_active,
        );
        return FourClassInspectorMultipliers {
            regime: scales.regime,
            base_fp10: scales.base_fp10,
            elastic_fp10: scales.elastic_fp10,
            member_metadata_fp10: 1024,
            wire_feedback_scale_q8: q8,
            server_shaping_active,
            provenance: ReconstructionProvenance::Stale,
        };
    }
    if inputs.srtt_us == 0 {
        if server_shaping_active {
            let (mut regime, anchor) = if q8 < 38 {
                conservative_anchor_from_q8(q8)
            } else if q8 < 255 {
                conservative_anchor_from_q8(q8)
            } else {
                (CongestionRegime::MildQueueing, [1024, 1024, 768, 154])
            };
            if regime.severity() == 0 {
                regime = CongestionRegime::MildQueueing;
            }
            return FourClassInspectorMultipliers {
                regime,
                base_fp10: anchor,
                elastic_fp10: anchor,
                member_metadata_fp10: 1024,
                wire_feedback_scale_q8: q8,
                server_shaping_active,
                provenance: ReconstructionProvenance::ColdAnchored,
            };
        }
        return FourClassInspectorMultipliers {
            regime: CongestionRegime::Nominal,
            base_fp10: [1024; 4],
            elastic_fp10: [1024; 4],
            member_metadata_fp10: 1024,
            wire_feedback_scale_q8: q8,
            server_shaping_active: false,
            provenance: ReconstructionProvenance::ColdAnchored,
        };
    }

    let delta = inputs
        .prev_drop_count
        .map(|prev| inputs.drop_count.saturating_sub(prev))
        .unwrap_or(0);
    let snap = RateRingSnapshot {
        window_ms: 960,
        flags: 0,
        rx_bytes_per_sec: inputs.rx_bps,
        tx_bytes_per_sec: inputs.tx_bps,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: inputs.srtt_us,
        rttvar_us: inputs.rttvar_us,
        min_rtt_us: inputs.min_rtt_us,
        inflight_bytes: inputs.inflight_bytes,
        auth_drops_total: inputs.drop_count as u64,
        recent_auth_drops: delta,
        security_rejects_total: 0,
    };
    let mut scales = compute_feedback_scales_with(&snap, delta, server_shaping_active);
    let mut provenance = if inputs.prev_drop_count.is_none() {
        ReconstructionProvenance::UnknownDrops
    } else {
        ReconstructionProvenance::ConservativeAnchor
    };
    if q8 < 255 {
        let curve_q8 = encode_anon_q8(scales.base_fp10[3]);
        if q8 < curve_q8 {
            let (anchor_regime, anchor_base) = conservative_anchor_from_q8(q8);
            for i in 0..4 {
                scales.base_fp10[i] = scales.base_fp10[i].min(anchor_base[i]);
            }
            scales.elastic_fp10 = scales.base_fp10;
            scales.regime = scales.regime.max_severity(anchor_regime);
            if anchor_regime == CongestionRegime::HeavyCongestion {
                scales.heavy_congestion = true;
            }
            provenance = ReconstructionProvenance::ConservativeAnchor;
        }
    }
    FourClassInspectorMultipliers {
        regime: scales.regime,
        base_fp10: scales.base_fp10,
        elastic_fp10: scales.elastic_fp10,
        member_metadata_fp10: 1024,
        wire_feedback_scale_q8: q8,
        server_shaping_active,
        provenance,
    }
}

/// Verifies a coherent feedback record's published scales against the shared
/// pure function for synchronized inputs.
pub fn coherent_scales_match(
    srtt_us: u32,
    rttvar_us: u32,
    min_rtt_us: u32,
    rx_bps: u64,
    tx_bps: u64,
    inflight_bytes: u32,
    window_drop_count: u32,
    base_fp10: [u16; 4],
    elastic_fp10: [u16; 4],
) -> bool {
    let snap = RateRingSnapshot {
        window_ms: 960,
        flags: 0,
        rx_bytes_per_sec: rx_bps,
        tx_bytes_per_sec: tx_bps,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us,
        rttvar_us,
        min_rtt_us,
        inflight_bytes,
        auth_drops_total: 0,
        recent_auth_drops: window_drop_count,
        security_rejects_total: 0,
    };
    let scales = compute_feedback_scales(&snap, window_drop_count);
    scales.base_fp10 == base_fp10 && scales.elastic_fp10 == elastic_fp10
}
