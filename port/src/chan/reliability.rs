//! Reliable BulkPage ACK/NACK state, exact-byte retention, and timer math
//! (locked specification §3; implementation plan P1.2–P1.8).
//!
//! Every transport identity is `(session implicit, direction, generation,
//! MeshLane::BulkPage, seq_nonce)`.  Multipath adds a bounded per-stream/RPC
//! one-outstanding tracker (`StreamOutstanding`), but transport acknowledgement
//! remains distinct from stream cursor accounting, replay windows and VFS
//! commit state.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::cmp::Ordering;

use crypto::lane::MeshLane;
use crypto::session::Direction;

use super::tlv::SackNack;
use crate::clock;

/// Maximum unacknowledged sequence distance in one direction (spec §3.3).
pub const WINDOW_MAX_UNACKED: u64 = 48;
/// Default per-direction retained sealed-frame byte ceiling (512 KiB).
pub const DEFAULT_MAX_RETAINED_BYTES: usize = 512 * 1024;
/// Hard ceiling on a configured retained-byte budget: `48 * 32 KiB`.
pub const MAX_RETAINED_BYTES_CEILING: usize = 48 * 32 * 1024;
/// Maximum retained NACK-history identities.
pub const NACK_HISTORY_MAX: usize = 128;
/// Aggregate NACK rate-limit allowance per window.
pub const NACK_RATE_LIMIT_COUNT: u32 = 16;
/// Aggregate NACK rate-limit window.
pub const NACK_RATE_LIMIT_WINDOW_MS: u64 = 100;
/// Maximum distinct stream/RPC affinity keys with one outstanding frame.
pub const STREAM_OUTSTANDING_MAX: usize = 256;

/// Reliability state-machine failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReliabilityError {
    /// The identity is not a valid BulkPage ordinary frame identity.
    InvalidIdentity,
    /// `seq_nonce == u64::MAX` is never assignable or acceptable.
    SequenceExhausted,
    /// The candidate next sequence violates the window/floor rule.
    SequenceWindow,
    /// Adding this sealed frame would exceed the retained-byte budget.
    RetainedByteLimit,
    /// The configured retained-byte budget exceeds the hard ceiling.
    InvalidRetentionLimit,
    /// The stream/RPC already has one unacknowledged data frame.
    StreamBusy,
    /// The bounded stream/RPC outstanding table is full.
    StreamTableFull,
}

/// Full transport identity of one BulkPage frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportIdentity {
    /// The acknowledged BulkPage data direction.
    pub direction: Direction,
    /// The generation the authenticated data frame belongs to.
    pub generation: u32,
    /// Always `MeshLane::BulkPage` for acknowledged frames.
    pub lane: MeshLane,
    /// The frame's sequence nonce (`u64::MAX` invalid on ordinary frames).
    pub seq_nonce: u64,
}

impl TransportIdentity {
    /// Construct a BulkPage identity, refusing `u64::MAX` and other lanes.
    pub fn bulk(
        direction: Direction,
        generation: u32,
        seq_nonce: u64,
    ) -> Result<TransportIdentity, ReliabilityError> {
        let identity = TransportIdentity {
            direction,
            generation,
            lane: MeshLane::BulkPage,
            seq_nonce,
        };
        identity.validate()?;
        Ok(identity)
    }

    /// Validate the identity contract.
    pub fn validate(&self) -> Result<(), ReliabilityError> {
        if self.lane != MeshLane::BulkPage || self.seq_nonce == u64::MAX {
            return Err(ReliabilityError::InvalidIdentity);
        }
        Ok(())
    }

    /// The scope this identity belongs to (session/direction/generation/lane).
    pub fn scope(&self) -> AckScope {
        AckScope {
            direction: self.direction,
            generation: self.generation,
            lane: self.lane,
        }
    }
}

impl Ord for TransportIdentity {
    fn cmp(&self, other: &Self) -> Ordering {
        identity_key(self).cmp(&identity_key(other))
    }
}

impl PartialOrd for TransportIdentity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn direction_rank(direction: Direction) -> u8 {
    match direction {
        Direction::ClientToServer => 0,
        Direction::ServerToClient => 1,
    }
}

fn identity_key(identity: &TransportIdentity) -> (u8, u32, u8, u64) {
    (
        direction_rank(identity.direction),
        identity.generation,
        identity.lane as u8,
        identity.seq_nonce,
    )
}

/// One direction/generation/lane acknowledgement scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AckScope {
    /// The acknowledged BulkPage data direction.
    pub direction: Direction,
    /// Authenticated generation of that data direction.
    pub generation: u32,
    /// Always `MeshLane::BulkPage`.
    pub lane: MeshLane,
}

impl AckScope {
    /// The BulkPage scope for a direction and generation.
    pub const fn bulk(direction: Direction, generation: u32) -> AckScope {
        AckScope {
            direction,
            generation,
            lane: MeshLane::BulkPage,
        }
    }
}

impl Ord for AckScope {
    fn cmp(&self, other: &Self) -> Ordering {
        (direction_rank(self.direction), self.generation, self.lane as u8).cmp(&(
            direction_rank(other.direction),
            other.generation,
            other.lane as u8,
        ))
    }
}

impl PartialOrd for AckScope {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `ack_floor` from spec §3.2: sentinel `u64::MAX` means floor zero, otherwise
/// `cum_ack_seq + 1` (checked: `cum_ack_seq != u64::MAX` guarantees room).
pub const fn ack_floor(cum_ack_seq: u64) -> u64 {
    if cum_ack_seq == u64::MAX {
        0
    } else {
        cum_ack_seq.saturating_add(1)
    }
}

/// The sequence named by SACK bit `bit`, or `None` when the bit overflows or
/// would represent the invalid ordinary sequence `u64::MAX`.
pub fn sack_seq_for_bit(cum_ack_seq: u64, bit: u32) -> Option<u64> {
    if bit >= 64 {
        return None;
    }
    let floor = ack_floor(cum_ack_seq);
    let seq = floor.checked_add(u64::from(bit))?;
    if seq == u64::MAX {
        None
    } else {
        Some(seq)
    }
}

/// Clear every bitmap bit that overflows or would represent `u64::MAX`.
pub fn sanitize_sack_bitmap(cum_ack_seq: u64, bitmap: u64) -> u64 {
    let mut clean = 0u64;
    for bit in 0..64u32 {
        if (bitmap >> bit) & 1 != 0 && sack_seq_for_bit(cum_ack_seq, bit).is_some() {
            clean |= 1u64 << bit;
        }
    }
    clean
}

/// Whether a parsed `SackNack` is canonical: overflow and `u64::MAX` bits are
/// zero.  Used by strict validation paths and diagnostics.
pub fn sack_nack_is_canonical(ack: SackNack) -> bool {
    sanitize_sack_bitmap(ack.cum_ack_seq, ack.sack_bitmap) == ack.sack_bitmap
}

#[derive(Clone, Debug, Default)]
struct ReceiverScope {
    cum_ack: Option<u64>,
    above: BTreeSet<u64>,
}

impl ReceiverScope {
    fn advance(&mut self) {
        loop {
            let Some(cum) = self.cum_ack else { break };
            let Some(next) = cum.checked_add(1) else { break };
            if next == u64::MAX {
                break;
            }
            if self.above.remove(&next) {
                self.cum_ack = Some(next);
            } else {
                break;
            }
        }
    }

    fn snapshot(&self) -> SackNack {
        let cum_ack_seq = self.cum_ack.unwrap_or(u64::MAX);
        let mut sack_bitmap = 0u64;
        for bit in 0..64u32 {
            let Some(seq) = sack_seq_for_bit(cum_ack_seq, bit) else { continue };
            if self.above.contains(&seq) {
                sack_bitmap |= 1u64 << bit;
            }
        }
        if cum_ack_seq != u64::MAX {
            sack_bitmap &= !1;
        }
        SackNack {
            cum_ack_seq,
            sack_bitmap,
            nack_seq: u64::MAX,
        }
    }

    fn covers(&self, seq: u64) -> bool {
        if self.cum_ack.is_some_and(|cum| seq <= cum) {
            return true;
        }
        self.above.contains(&seq)
    }
}

/// What recording a frame did to the receive acknowledgement state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveOutcome {
    /// A new sequence was accepted.
    Accepted,
    /// A valid duplicate refreshed the state without changing coverage.
    Duplicate,
}

/// Generation-scoped receive ACK tracker (spec §3.1/§3.2).
#[derive(Clone, Debug, Default)]
pub struct ReceiveTracker {
    scopes: BTreeMap<AckScope, ReceiverScope>,
}

impl ReceiveTracker {
    /// A fresh tracker with no received frames.
    pub fn new() -> ReceiveTracker {
        ReceiveTracker::default()
    }

    /// Record a verified BulkPage frame.  Duplicate records are idempotent.
    pub fn record(&mut self, identity: TransportIdentity) -> Result<ReceiveOutcome, ReliabilityError> {
        identity.validate()?;
        let scope = identity.scope();
        let state = self.scopes.entry(scope).or_default();
        if state.covers(identity.seq_nonce) {
            return Ok(ReceiveOutcome::Duplicate);
        }
        let floor = state.cum_ack.map(ack_floor).unwrap_or(0);
        let Some(delta) = identity.seq_nonce.checked_sub(floor) else {
            return Ok(ReceiveOutcome::Duplicate);
        };
        if delta >= 64 {
            return Err(ReliabilityError::SequenceWindow);
        }
        if state.cum_ack.is_none() && identity.seq_nonce == 0 {
            state.cum_ack = Some(0);
            state.advance();
        } else if state.cum_ack.is_some_and(|cum| identity.seq_nonce == cum.saturating_add(1)) {
            state.cum_ack = Some(identity.seq_nonce);
            state.advance();
        } else {
            state.above.insert(identity.seq_nonce);
        }
        Ok(ReceiveOutcome::Accepted)
    }

    /// Whether `identity`'s sequence is already cumulatively or selectively
    /// covered.
    pub fn covers(&self, identity: TransportIdentity) -> bool {
        if identity.validate().is_err() {
            return false;
        }
        self.scopes
            .get(&identity.scope())
            .is_some_and(|state| state.covers(identity.seq_nonce))
    }

    /// The ACK state for a direction/generation scope.
    pub fn snapshot(&self, direction: Direction, generation: u32) -> SackNack {
        self.snapshot_for(AckScope::bulk(direction, generation))
    }

    /// The ACK state for an explicit scope.
    pub fn snapshot_for(&self, scope: AckScope) -> SackNack {
        self.scopes.get(&scope).map(ReceiverScope::snapshot).unwrap_or(SackNack {
            cum_ack_seq: u64::MAX,
            sack_bitmap: 0,
            nack_seq: u64::MAX,
        })
    }

    /// Whether any frame has been recorded for this scope.
    pub fn has_state(&self, direction: Direction, generation: u32) -> bool {
        self.scopes.contains_key(&AckScope::bulk(direction, generation))
    }

    /// Drop all state for a cancelled/retired generation.
    pub fn clear_generation(&mut self, generation: u32) {
        self.scopes.retain(|scope, _| scope.generation != generation);
    }
}

/// Bounded NACK history with per-identity dedup, cooldown and aggregate rate
/// limiting (spec §3.5).
#[derive(Clone, Debug, Default)]
pub struct NackLimiter {
    history: BTreeMap<TransportIdentity, u64>,
    window_start_ms: Option<u64>,
    window_count: u32,
    pending: BTreeMap<TransportIdentity, u64>,
}

impl NackLimiter {
    /// A fresh limiter with empty history.
    pub fn new() -> NackLimiter {
        NackLimiter::default()
    }

    /// Note a Stage-1-pass/Stage-2-fail outcome.  Returns `true` when a NACK
    /// should be emitted immediately.
    pub fn note_failure(
        &mut self,
        tracker: &ReceiveTracker,
        identity: TransportIdentity,
        now_ms: u64,
    ) -> bool {
        if identity.validate().is_err() || tracker.covers(identity) {
            return false;
        }
        if let Some(&last) = self.history.get(&identity) {
            if now_ms < last || now_ms < last.saturating_add(clock::NACK_COOLDOWN_MS) {
                return false;
            }
        }
        let start = match self.window_start_ms {
            Some(start) => {
                if now_ms >= start.saturating_add(NACK_RATE_LIMIT_WINDOW_MS) && now_ms >= start {
                    self.window_start_ms = Some(now_ms);
                    self.window_count = 0;
                    now_ms
                } else {
                    start
                }
            }
            None => {
                self.window_start_ms = Some(now_ms);
                self.window_count = 0;
                now_ms
            }
        };
        let _ = start;
        if self.window_count >= NACK_RATE_LIMIT_COUNT {
            return false;
        }
        self.window_count = self.window_count.saturating_add(1);
        self.history.insert(identity, now_ms);
        while self.history.len() > NACK_HISTORY_MAX {
            let oldest = self
                .history
                .iter()
                .min_by_key(|(identity, stamp)| (**stamp, **identity))
                .map(|(identity, _)| *identity);
            match oldest {
                Some(key) => {
                    self.history.remove(&key);
                }
                None => break,
            }
        }
        self.pending.insert(identity, now_ms);
        while self.pending.len() > NACK_HISTORY_MAX {
            let oldest = self
                .pending
                .iter()
                .min_by_key(|(identity, stamp)| (**stamp, **identity))
                .map(|(identity, _)| *identity);
            match oldest {
                Some(key) => {
                    self.pending.remove(&key);
                }
                None => break,
            }
        }
        true
    }

    /// Number of bounded history entries.
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Number of bounded pending NACK entries.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Peek the pending NACK sequence for a scope.
    pub fn peek_pending(&self, direction: Direction, generation: u32) -> Option<u64> {
        self.pending
            .keys()
            .find(|identity| {
                identity.direction == direction
                    && identity.generation == generation
                    && identity.lane == MeshLane::BulkPage
            })
            .map(|identity| identity.seq_nonce)
    }

    /// Take the pending NACK sequence for a scope (immediate emission).
    pub fn take_pending(&mut self, direction: Direction, generation: u32) -> Option<u64> {
        let key = self.pending.keys().find(|identity| {
            identity.direction == direction
                && identity.generation == generation
                && identity.lane == MeshLane::BulkPage
        }).copied()?;
        self.pending.remove(&key).map(|_| key.seq_nonce)
    }

    /// Drop pending and historical state for a generation.
    pub fn clear_generation(&mut self, generation: u32) {
        self.history.retain(|identity, _| identity.generation != generation);
        self.pending.retain(|identity, _| identity.generation != generation);
    }
}

/// Monotonic-clock RTT estimator and base RTO (spec §3.4).
#[derive(Clone, Copy, Debug)]
pub struct RttEstimator {
    srtt_ms: Option<u64>,
    rttvar_ms: u64,
    base_rto_ms: u64,
}

impl Default for RttEstimator {
    fn default() -> RttEstimator {
        RttEstimator::new()
    }
}

impl RttEstimator {
    /// Initial RTO with no RTT sample yet.
    pub const fn new() -> RttEstimator {
        RttEstimator {
            srtt_ms: None,
            rttvar_ms: 0,
            base_rto_ms: clock::INITIAL_RTO_MS,
        }
    }

    /// Observe one RTT sample in milliseconds and update the base RTO,
    /// clamped to `[MIN_RTO_MS, MAX_BASE_RTO_MS]`.
    pub fn observe(&mut self, sample_ms: u64) {
        match self.srtt_ms {
            None => {
                self.srtt_ms = Some(sample_ms);
                self.rttvar_ms = sample_ms / 2;
            }
            Some(srtt) => {
                let diff = srtt.abs_diff(sample_ms);
                self.rttvar_ms = (self.rttvar_ms.saturating_mul(3).saturating_add(diff)) / 4;
                self.srtt_ms = Some((srtt.saturating_mul(7).saturating_add(sample_ms)) / 8);
            }
        }
        let srtt = self.srtt_ms.unwrap_or(clock::INITIAL_RTO_MS);
        let variance = self.rttvar_ms.saturating_mul(4).max(1);
        let raw = srtt.saturating_add(variance);
        self.base_rto_ms = raw.clamp(clock::MIN_RTO_MS, clock::MAX_BASE_RTO_MS);
    }

    /// Current base RTO used for retransmission deadlines.
    pub const fn base_rto_ms(&self) -> u64 {
        self.base_rto_ms
    }

    /// Smoothed RTT sample, if one has been observed.
    pub const fn srtt_ms(&self) -> Option<u64> {
        self.srtt_ms
    }

    /// Smoothed RTT variance in milliseconds.
    pub const fn rttvar_ms(&self) -> u64 {
        self.rttvar_ms
    }
}

/// One unacknowledged BulkPage data frame per stream/RPC (spec §4).
///
/// The tracker is bounded (`STREAM_OUTSTANDING_MAX` entries), keyed by an
/// opaque caller affinity key (stream id or RPC tag) and maps that key to
/// the transport sequence of its single outstanding frame.  Additional frames
/// for the same key are refused with [`ReliabilityError::StreamBusy`] until
/// the sequence retires by ACK or is reconciled away.
#[derive(Clone, Debug)]
pub struct StreamOutstanding {
    by_key: BTreeMap<u64, u64>,
    by_seq: BTreeMap<u64, u64>,
    max_keys: usize,
}

impl Default for StreamOutstanding {
    fn default() -> StreamOutstanding {
        StreamOutstanding::new()
    }
}

impl StreamOutstanding {
    /// An empty tracker bounded to [`STREAM_OUTSTANDING_MAX`] keys.
    pub fn new() -> StreamOutstanding {
        StreamOutstanding {
            by_key: BTreeMap::new(),
            by_seq: BTreeMap::new(),
            max_keys: STREAM_OUTSTANDING_MAX,
        }
    }

    /// An empty tracker with an explicit bounded key limit.
    pub fn with_limit(max_keys: usize) -> StreamOutstanding {
        StreamOutstanding {
            by_key: BTreeMap::new(),
            by_seq: BTreeMap::new(),
            max_keys: max_keys.min(STREAM_OUTSTANDING_MAX),
        }
    }

    /// Admit `seq` as the single outstanding frame for `key`.
    pub fn admit(&mut self, key: u64, seq: u64) -> Result<(), ReliabilityError> {
        if self.by_key.contains_key(&key) {
            return Err(ReliabilityError::StreamBusy);
        }
        if self.by_key.len() >= self.max_keys {
            return Err(ReliabilityError::StreamTableFull);
        }
        self.by_key.insert(key, seq);
        self.by_seq.insert(seq, key);
        Ok(())
    }

    /// The outstanding sequence for `key`, if any.
    pub fn outstanding(&self, key: u64) -> Option<u64> {
        self.by_key.get(&key).copied()
    }

    /// Whether `key` currently has an unacknowledged frame.
    pub fn is_busy(&self, key: u64) -> bool {
        self.by_key.contains_key(&key)
    }

    /// Retire `seq` if it is the outstanding frame for `key`.
    pub fn retire(&mut self, key: u64, seq: u64) -> bool {
        if self.by_key.get(&key) != Some(&seq) {
            return false;
        }
        self.by_key.remove(&key);
        self.by_seq.remove(&seq);
        true
    }

    /// Retire any key waiting on `seq` (used after ACK retirement).
    pub fn retire_seq(&mut self, seq: u64) -> Option<u64> {
        let key = self.by_seq.remove(&seq)?;
        if self.by_key.get(&key) == Some(&seq) {
            self.by_key.remove(&key);
        }
        Some(key)
    }

    /// Retire every outstanding sequence not present in `retained`.
    pub fn retain_seqs(&mut self, retained: &[u64]) -> usize {
        let retired: Vec<u64> = self
            .by_seq
            .keys()
            .filter(|seq| !retained.contains(seq))
            .copied()
            .collect();
        for seq in &retired {
            let _ = self.retire_seq(*seq);
        }
        retired.len()
    }

    /// Number of keys with an outstanding frame.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Whether no key is outstanding.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Drop every outstanding entry.
    pub fn clear(&mut self) {
        self.by_key.clear();
        self.by_seq.clear();
    }
}

#[derive(Clone, Debug)]
struct RetainedFrame {
    packet: Vec<u8>,
    first_tx_ms: u64,
    last_tx_ms: u64,
    transmissions: u32,
    deadline_ms: u64,
}

/// The result of applying one `EXT_SACK_NACK` record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AckApply {
    /// Retired frame identities, in ascending order.
    pub retired: Vec<TransportIdentity>,
    /// Sum of exact sealed packet lengths retired by this ACK.
    pub retired_bytes: usize,
    /// Last RTT sample observed from a non-retransmitted retired frame.
    pub rtt_sample_ms: Option<u64>,
}

/// Send-side exact-byte retention with ACK retirement, NACK/timeout
/// retransmission, RTT estimation and bounded memory (spec §3.2–§3.4).
#[derive(Clone, Debug)]
pub struct RetainedStore {
    frames: BTreeMap<TransportIdentity, RetainedFrame>,
    retained_bytes: usize,
    max_bytes: usize,
    cumulative: BTreeMap<AckScope, u64>,
    rtt: RttEstimator,
}

impl RetainedStore {
    /// Build a store with a retained-byte budget no greater than the locked
    /// `48 * 32 KiB` ceiling.
    pub fn new(max_bytes: usize) -> Result<RetainedStore, ReliabilityError> {
        if max_bytes > MAX_RETAINED_BYTES_CEILING {
            return Err(ReliabilityError::InvalidRetentionLimit);
        }
        Ok(RetainedStore {
            frames: BTreeMap::new(),
            retained_bytes: 0,
            max_bytes,
            cumulative: BTreeMap::new(),
            rtt: RttEstimator::new(),
        })
    }

    /// Build a store, clamping an oversized budget to the locked ceiling.
    pub fn clamped(max_bytes: usize) -> RetainedStore {
        let max_bytes = max_bytes.min(MAX_RETAINED_BYTES_CEILING);
        RetainedStore {
            frames: BTreeMap::new(),
            retained_bytes: 0,
            max_bytes,
            cumulative: BTreeMap::new(),
            rtt: RttEstimator::new(),
        }
    }

    /// Drop every retained frame and ACK cursor, returning the cleared bytes.
    pub fn clear_all(&mut self) -> usize {
        let cleared = self.retained_bytes;
        self.frames.clear();
        self.retained_bytes = 0;
        self.cumulative.clear();
        cleared
    }

    /// The configured retained-byte ceiling.
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Sum of retained exact sealed packet lengths.
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    /// Number of retained frames.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no frame is retained.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Current base RTO.
    pub fn base_rto_ms(&self) -> u64 {
        self.rtt.base_rto_ms()
    }

    /// Current `ack_floor` for a scope (0 while no cumulative ACK arrived).
    pub fn ack_floor_for(&self, scope: AckScope) -> u64 {
        self.cumulative
            .get(&scope)
            .map(|cum| ack_floor(*cum))
            .unwrap_or(0)
    }

    /// Highest cumulative ACK sequence observed, or `u64::MAX` sentinel.
    pub fn highest_cum_ack(&self, scope: AckScope) -> u64 {
        self.cumulative.get(&scope).copied().unwrap_or(u64::MAX)
    }

    /// Enforce sequence-floor, 48-frame distance and retained-byte budgets
    /// before a candidate sequence is sealed.
    pub fn can_assign(
        &self,
        scope: AckScope,
        next_seq: u64,
        packet_bytes: usize,
    ) -> Result<(), ReliabilityError> {
        if scope.lane != MeshLane::BulkPage {
            return Err(ReliabilityError::InvalidIdentity);
        }
        if next_seq == u64::MAX {
            return Err(ReliabilityError::SequenceExhausted);
        }
        let floor = self.ack_floor_for(scope);
        if next_seq < floor {
            return Err(ReliabilityError::SequenceWindow);
        }
        let distance = next_seq.checked_sub(floor).ok_or(ReliabilityError::SequenceWindow)?;
        if distance >= WINDOW_MAX_UNACKED {
            return Err(ReliabilityError::SequenceWindow);
        }
        match self.retained_bytes.checked_add(packet_bytes) {
            Some(total) if total <= self.max_bytes => Ok(()),
            _ => Err(ReliabilityError::RetainedByteLimit),
        }
    }

    /// Retain one exact sealed inner packet.
    pub fn retain(
        &mut self,
        identity: TransportIdentity,
        packet: Vec<u8>,
        now_ms: u64,
    ) -> Result<(), ReliabilityError> {
        identity.validate()?;
        if self.frames.contains_key(&identity) {
            return Err(ReliabilityError::InvalidIdentity);
        }
        let total = self
            .retained_bytes
            .checked_add(packet.len())
            .ok_or(ReliabilityError::RetainedByteLimit)?;
        if total > self.max_bytes {
            return Err(ReliabilityError::RetainedByteLimit);
        }
        let deadline_ms = clock::deadline_after(now_ms, self.rtt.base_rto_ms());
        self.retained_bytes = total;
        self.frames.insert(
            identity,
            RetainedFrame {
                packet,
                first_tx_ms: now_ms,
                last_tx_ms: now_ms,
                transmissions: 1,
                deadline_ms,
            },
        );
        Ok(())
    }

    /// The exact retained packet bytes for an identity.
    pub fn retained_packet(&self, identity: TransportIdentity) -> Option<&[u8]> {
        self.frames.get(&identity).map(|frame| frame.packet.as_slice())
    }

    /// Retained sequence numbers for a scope, ascending.
    pub fn retained_seqs(&self, scope: AckScope) -> Vec<u64> {
        self.frames
            .keys()
            .filter(|identity| {
                identity.direction == scope.direction
                    && identity.generation == scope.generation
                    && identity.lane == scope.lane
            })
            .map(|identity| identity.seq_nonce)
            .collect()
    }

    /// Number of retained frames for a scope.
    pub fn retained_len_for(&self, scope: AckScope) -> usize {
        self.frames
            .keys()
            .filter(|identity| {
                identity.direction == scope.direction
                    && identity.generation == scope.generation
                    && identity.lane == scope.lane
            })
            .count()
    }

    /// Whether every retained frame for a scope has retired.
    pub fn generation_is_drained(&self, scope: AckScope) -> bool {
        !self.frames.keys().any(|identity| {
            identity.direction == scope.direction
                && identity.generation == scope.generation
                && identity.lane == scope.lane
        })
    }

    fn retire_matching(&mut self, scope: AckScope, predicate: impl Fn(u64) -> bool, now_ms: u64) -> AckApply {
        let keys: Vec<TransportIdentity> = self
            .frames
            .keys()
            .filter(|identity| {
                identity.direction == scope.direction
                    && identity.generation == scope.generation
                    && identity.lane == scope.lane
                    && predicate(identity.seq_nonce)
            })
            .copied()
            .collect();
        let mut apply = AckApply::default();
        for key in keys {
            let Some(frame) = self.frames.remove(&key) else { continue };
            let packet_bytes = frame.packet.len();
            self.retained_bytes = self.retained_bytes.saturating_sub(packet_bytes);
            apply.retired_bytes = apply.retired_bytes.saturating_add(packet_bytes);
            if frame.transmissions == 1 {
                let sample = now_ms.saturating_sub(frame.first_tx_ms);
                self.rtt.observe(sample);
                apply.rtt_sample_ms = Some(sample);
            }
            apply.retired.push(key);
        }
        apply
    }

    /// Apply a parsed ACK record: cumulative retirement only when the sentinel
    /// is not `u64::MAX`; SACK retirement uses `ack_floor` in both sentinel and
    /// ordinary cases.  Retired storage is released immediately.
    pub fn apply_ack(
        &mut self,
        scope: AckScope,
        ack: SackNack,
        now_ms: u64,
    ) -> Result<AckApply, ReliabilityError> {
        if scope.lane != MeshLane::BulkPage {
            return Err(ReliabilityError::InvalidIdentity);
        }
        let mut apply = AckApply::default();
        if ack.cum_ack_seq != u64::MAX {
            let advance = self
                .cumulative
                .get(&scope)
                .is_none_or(|previous| ack_is_newer(ack.cum_ack_seq, *previous));
            if advance {
                self.cumulative.insert(scope, ack.cum_ack_seq);
            }
            let cumulative = self.retire_matching(
                scope,
                |seq| seq <= ack.cum_ack_seq,
                now_ms,
            );
            Self::merge_apply(&mut apply, cumulative);
        }
        if ack.sack_bitmap != 0 {
            let mut selective = Vec::new();
            for bit in 0..64u32 {
                if (ack.sack_bitmap >> bit) & 1 == 0 {
                    continue;
                }
                if let Some(seq) = sack_seq_for_bit(ack.cum_ack_seq, bit) {
                    selective.push(seq);
                }
            }
            if !selective.is_empty() {
                let retired = self.retire_matching(
                    scope,
                    |seq| selective.contains(&seq),
                    now_ms,
                );
                Self::merge_apply(&mut apply, retired);
            }
        }
        Ok(apply)
    }

    fn merge_apply(target: &mut AckApply, mut extra: AckApply) {
        target.retired.append(&mut extra.retired);
        target.retired_bytes = target.retired_bytes.saturating_add(extra.retired_bytes);
        if extra.rtt_sample_ms.is_some() {
            target.rtt_sample_ms = extra.rtt_sample_ms;
        }
    }

    /// Scan timed-out retained frames and return exact packets to retransmit,
    /// updating truncated exponential deadlines.
    pub fn due_retransmissions(&mut self, now_ms: u64) -> Vec<(TransportIdentity, Vec<u8>)> {
        let due: Vec<TransportIdentity> = self
            .frames
            .iter()
            .filter(|(_, frame)| now_ms >= frame.deadline_ms)
            .map(|(identity, _)| *identity)
            .collect();
        let base = self.rtt.base_rto_ms();
        let mut out = Vec::with_capacity(due.len());
        for identity in due {
            let Some(frame) = self.frames.get_mut(&identity) else { continue };
            frame.transmissions = frame.transmissions.saturating_add(1);
            frame.last_tx_ms = now_ms;
            let attempt = frame.transmissions.saturating_sub(1);
            let delay = clock::rto_backoff_ms(base, attempt);
            frame.deadline_ms = clock::deadline_after(now_ms, delay);
            out.push((identity, frame.packet.clone()));
        }
        out
    }

    /// Retransmit the frame named by a NACK immediately when it is retained.
    pub fn nack_retransmit(
        &mut self,
        identity: TransportIdentity,
        now_ms: u64,
    ) -> Option<Vec<u8>> {
        if identity.validate().is_err() {
            return None;
        }
        let base = self.rtt.base_rto_ms();
        let frame = self.frames.get_mut(&identity)?;
        frame.transmissions = frame.transmissions.saturating_add(1);
        frame.last_tx_ms = now_ms;
        let attempt = frame.transmissions.saturating_sub(1);
        frame.deadline_ms = clock::deadline_after(now_ms, clock::rto_backoff_ms(base, attempt));
        Some(frame.packet.clone())
    }

    /// Drop every retained frame and ACK cursor for a cancelled scope,
    /// returning the cleared exact packet bytes.
    pub fn clear_scope(&mut self, scope: AckScope) -> usize {
        let keys: Vec<TransportIdentity> = self
            .frames
            .keys()
            .filter(|identity| {
                identity.direction == scope.direction
                    && identity.generation == scope.generation
                    && identity.lane == scope.lane
            })
            .copied()
            .collect();
        let mut cleared = 0usize;
        for key in keys {
            if let Some(frame) = self.frames.remove(&key) {
                let bytes = frame.packet.len();
                self.retained_bytes = self.retained_bytes.saturating_sub(bytes);
                cleared = cleared.saturating_add(bytes);
            }
        }
        self.cumulative.remove(&scope);
        cleared
    }
}

fn ack_is_newer(new_cum: u64, previous_cum: u64) -> bool {
    new_cum > previous_cum
}

/// Receiver-side reliability driver: tracker, NACK limiter, coalesced ACK
/// scheduling and piggyback state (spec §3.5–§3.6).
#[derive(Clone, Debug)]
pub struct ReliableReceiver {
    tracker: ReceiveTracker,
    limiter: NackLimiter,
    ack_delay_ms: u64,
    ack_due_ms: Option<u64>,
    ack_version: u64,
    acked_version: u64,
}

impl ReliableReceiver {
    /// Build a receiver with the configured ACK delay clamped to 1..=10 ms.
    pub fn new(ack_delay_ms: u64) -> ReliableReceiver {
        let mut receiver = ReliableReceiver {
            tracker: ReceiveTracker::new(),
            limiter: NackLimiter::new(),
            ack_delay_ms: clock::ACK_DELAY_MS,
            ack_due_ms: None,
            ack_version: 0,
            acked_version: 0,
        };
        receiver.set_ack_delay_ms(ack_delay_ms);
        receiver
    }

    /// Set the coalescing ACK delay (clamped to 1..=10 ms); returns the value.
    pub fn set_ack_delay_ms(&mut self, ack_delay_ms: u64) -> u64 {
        self.ack_delay_ms = clock::clamp_ack_delay_ms(ack_delay_ms);
        self.ack_delay_ms
    }

    /// The effective ACK delay in milliseconds.
    pub fn ack_delay_ms(&self) -> u64 {
        self.ack_delay_ms
    }

    /// Record one verified BulkPage frame (new or duplicate valid refresh).
    pub fn receive(
        &mut self,
        identity: TransportIdentity,
        now_ms: u64,
    ) -> Result<ReceiveOutcome, ReliabilityError> {
        let outcome = self.tracker.record(identity)?;
        self.ack_version = self.ack_version.saturating_add(1);
        self.ack_due_ms = Some(clock::deadline_after(now_ms, self.ack_delay_ms));
        Ok(outcome)
    }

    /// Note a Stage-1-pass/Stage-2-fail outcome.  Returns `true` when an
    /// immediate NACK is pending.
    pub fn note_payload_failure(
        &mut self,
        identity: TransportIdentity,
        now_ms: u64,
    ) -> bool {
        self.limiter.note_failure(&self.tracker, identity, now_ms)
    }

    /// The receiver's ACK snapshot for a direction/generation (without NACK).
    pub fn snapshot(&self, direction: Direction, generation: u32) -> SackNack {
        self.tracker.snapshot(direction, generation)
    }

    /// Whether this scope has any recorded receive state.
    pub fn has_state(&self, direction: Direction, generation: u32) -> bool {
        self.tracker.has_state(direction, generation)
    }

    /// The state to piggyback on reverse BulkPage traffic, when there is
    /// current ACK state to advertise.  The caller commits after sealing.
    pub fn peek_piggyback(
        &self,
        direction: Direction,
        generation: u32,
    ) -> Option<(SackNack, u64)> {
        if !self.tracker.has_state(direction, generation) {
            return None;
        }
        Some((self.tracker.snapshot(direction, generation), self.ack_version))
    }

    /// Commit a piggybacked ACK state after the reverse frame sealed.
    pub fn commit_piggyback(&mut self, version: u64) {
        if version > self.acked_version {
            self.acked_version = version;
        }
        if self.acked_version >= self.ack_version {
            self.ack_due_ms = None;
        }
    }

    /// Whether a standalone ACK/NACK is due at `now_ms`; returns the record
    /// and whether it asserts a NACK.
    pub fn due_standalone(
        &mut self,
        direction: Direction,
        generation: u32,
        now_ms: u64,
    ) -> Option<(SackNack, bool)> {
        if let Some(nack_seq) = self.limiter.peek_pending(direction, generation) {
            self.limiter.take_pending(direction, generation);
            let mut ack = self.tracker.snapshot(direction, generation);
            ack.nack_seq = nack_seq;
            self.acked_version = self.ack_version;
            self.ack_due_ms = None;
            return Some((ack, true));
        }
        let due = self.ack_due_ms?;
        if now_ms < due {
            return None;
        }
        if self.ack_version > self.acked_version {
            let ack = self.tracker.snapshot(direction, generation);
            self.acked_version = self.ack_version;
            self.ack_due_ms = None;
            return Some((ack, false));
        }
        self.ack_due_ms = None;
        None
    }

    /// Drop per-generation NACK/tracker state for a cancelled generation.
    pub fn clear_generation(&mut self, generation: u32) {
        self.tracker.clear_generation(generation);
        self.limiter.clear_generation(generation);
    }
}
