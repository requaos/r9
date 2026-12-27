#![forbid(unsafe_code)]

//! Bounded single-flight anti-congestion collector (M1.4/M3.5).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::layout::{
    EdgeKey, EdgeSample, NodeId, ReconstructionProvenance as LayoutProvenance,
    EDGE_FLAG_RBAC_SHAPING,
};
use crate::wire::{
    decode_r9cf_page, decode_r9ms_page, encode_anon_q8, encode_r9ms, reconstruct_inspector_coherent,
    reconstruct_inspector_r9ms, CoherentExpectation, CoherentFeedbackRecord, MeshEdgeStatWire,
    PaginationCursor, RecordFormat, SnapshotToken, WireError, MAX_RECORDS_PER_READ,
    MAX_RESPONSE_BYTES,
};

pub const DEFAULT_WINDOW_MS: u64 = 1000;
pub const IDLE_FLOOR_BPS: u64 = 1536;
pub const DEFAULT_BURST_INTERVALS: u64 = 8;
pub const MIN_ALLOWANCE_BYTES: u64 = 1;
pub const DEFAULT_PAGE_RECORDS: usize = 80;
pub const MAX_PEERS: usize = 32;
pub const MAX_QUEUED_WORK: usize = 32;
pub const MAX_COMPLETIONS: usize = 64;
pub const MAX_HISTORY_SAMPLES: usize = 60;
pub const MAX_HISTORY_KEYS: usize = 128;
pub const MAX_SAMPLES: usize = 1024;
pub const MAX_BASELINES: usize = 1024;
pub const MAX_DENIED_ENTRIES: usize = 64;
pub const MAX_CANCEL_LOG: usize = 64;
pub const CANCEL_ACK_DEADLINE_MS: u64 = 250;
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 500;
pub const REQUEST_WIRE_BYTES: u64 = 160;
pub const FRAMING_WIRE_BYTES: u64 = 148;
pub const MAX_STALE_RETRIES: u8 = 4;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct BudgetReservation {
    pub serial: u64,
    pub reserved_bytes: u64,
    pub issued_ms: u64,
}

/// Integer-only fixed-window telemetry token budget.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TelemetryBudget {
    window_ms: u64,
    active_link_bps: u64,
    burst_intervals: u64,
    allowance_bytes: u64,
    burst_cap_bytes: u64,
    tokens_bytes: u64,
    last_refill_ms: u64,
    paused: bool,
    measured_window_start_ms: u64,
    measured_window_bytes: u64,
    measured_rate_bps: u64,
    window_actual_bytes: u64,
    total_reserved_bytes: u64,
    total_actual_bytes: u64,
    reserved_outstanding: BTreeMap<u64, u64>,
    next_reservation_serial: u64,
    pub denials: u64,
}

impl TelemetryBudget {
    pub fn new() -> Self {
        Self::with_config(DEFAULT_WINDOW_MS, 0, DEFAULT_BURST_INTERVALS)
    }

    pub fn with_active_rate(active_link_bps: u64) -> Self {
        Self::with_config(DEFAULT_WINDOW_MS, active_link_bps, DEFAULT_BURST_INTERVALS)
    }

    pub fn with_config(window_ms: u64, active_link_bps: u64, burst_intervals: u64) -> Self {
        let window_ms = window_ms.max(1);
        let burst_intervals = burst_intervals.max(1);
        let allowance_bytes = Self::compute_allowance(active_link_bps, window_ms);
        let burst_cap_bytes = allowance_bytes.saturating_mul(burst_intervals);
        Self {
            window_ms,
            active_link_bps,
            burst_intervals,
            allowance_bytes,
            burst_cap_bytes,
            tokens_bytes: allowance_bytes,
            last_refill_ms: 0,
            paused: false,
            measured_window_start_ms: 0,
            measured_window_bytes: 0,
            measured_rate_bps: 0,
            window_actual_bytes: 0,
            total_reserved_bytes: 0,
            total_actual_bytes: 0,
            reserved_outstanding: BTreeMap::new(),
            next_reservation_serial: 0,
            denials: 0,
        }
    }

    fn compute_allowance(active_link_bps: u64, window_ms: u64) -> u64 {
        let active = (u128::from(active_link_bps) * u128::from(window_ms) * 2) / 1_000_000;
        let idle = (u128::from(IDLE_FLOOR_BPS) * u128::from(window_ms)) / 1000;
        let allowance = active.max(idle);
        let narrowed = allowance.min(u128::from(u64::MAX)) as u64;
        narrowed.max(MIN_ALLOWANCE_BYTES)
    }

    pub fn window_ms(&self) -> u64 {
        self.window_ms
    }

    pub fn idle_floor_bps(&self) -> u64 {
        IDLE_FLOOR_BPS
    }

    pub fn active_link_bps(&self) -> u64 {
        self.active_link_bps
    }

    pub fn allowance_bytes(&self) -> u64 {
        self.allowance_bytes
    }

    pub fn burst_cap_bytes(&self) -> u64 {
        self.burst_cap_bytes
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn measured_rate_bps(&self) -> u64 {
        self.measured_rate_bps
    }

    pub fn window_actual_bytes(&self) -> u64 {
        self.window_actual_bytes
    }

    pub fn total_actual_bytes(&self) -> u64 {
        self.total_actual_bytes
    }

    pub fn total_reserved_bytes(&self) -> u64 {
        self.total_reserved_bytes
    }

    pub fn reserved_outstanding_bytes(&self) -> u64 {
        self.reserved_outstanding.values().copied().sum()
    }

    pub fn active_reservations(&self) -> usize {
        self.reserved_outstanding.len()
    }

    fn roll_measured(&mut self, now_ms: u64) {
        if now_ms <= self.measured_window_start_ms {
            return;
        }
        let elapsed = now_ms - self.measured_window_start_ms;
        if elapsed >= self.window_ms {
            let rate = (u128::from(self.measured_window_bytes) * 1000) / u128::from(elapsed);
            self.measured_rate_bps = rate.min(u128::from(u64::MAX)) as u64;
            self.measured_window_bytes = 0;
            self.measured_window_start_ms = now_ms;
        }
    }

    pub fn refresh(&mut self, now_ms: u64) {
        self.roll_measured(now_ms);
        if self.paused {
            return;
        }
        if now_ms > self.last_refill_ms {
            let elapsed = now_ms - self.last_refill_ms;
            let intervals = elapsed / self.window_ms;
            if intervals > 0 {
                self.last_refill_ms = self
                    .last_refill_ms
                    .saturating_add(intervals.saturating_mul(self.window_ms));
                let credit = intervals.saturating_mul(self.allowance_bytes);
                self.tokens_bytes =
                    self.tokens_bytes.saturating_add(credit).min(self.burst_cap_bytes);
                self.window_actual_bytes = 0;
            }
        }
    }

    pub fn advance(&mut self, now_ms: u64) {
        self.refresh(now_ms);
    }

    pub fn set_active_rate(&mut self, now_ms: u64, active_link_bps: u64) {
        self.refresh(now_ms);
        let old_allowance = self.allowance_bytes;
        let was_full = self.tokens_bytes == old_allowance;
        self.active_link_bps = active_link_bps;
        self.allowance_bytes = Self::compute_allowance(active_link_bps, self.window_ms);
        self.burst_cap_bytes =
            self.allowance_bytes.saturating_mul(self.burst_intervals.max(1));
        if was_full {
            self.tokens_bytes = self.allowance_bytes;
        } else {
            self.tokens_bytes = self.tokens_bytes.min(self.burst_cap_bytes);
        }
    }

    pub fn available_bytes(&mut self, now_ms: u64) -> u64 {
        self.refresh(now_ms);
        self.tokens_bytes
    }

    pub fn tokens_bytes(&self) -> u64 {
        self.tokens_bytes
    }

    pub fn reserve(&mut self, now_ms: u64, worst_case_bytes: u64) -> Option<BudgetReservation> {
        self.refresh(now_ms);
        if self.paused || worst_case_bytes > self.tokens_bytes {
            self.denials = self.denials.saturating_add(1);
            return None;
        }
        self.tokens_bytes -= worst_case_bytes;
        self.next_reservation_serial = self.next_reservation_serial.saturating_add(1).max(1);
        let serial = self.next_reservation_serial;
        self.reserved_outstanding.insert(serial, worst_case_bytes);
        self.total_reserved_bytes = self.total_reserved_bytes.saturating_add(worst_case_bytes);
        Some(BudgetReservation { serial, reserved_bytes: worst_case_bytes, issued_ms: now_ms })
    }

    pub fn reconcile(
        &mut self,
        now_ms: u64,
        reservation: BudgetReservation,
        actual_wire_bytes: u64,
    ) -> bool {
        self.refresh(now_ms);
        let Some(reserved) = self.reserved_outstanding.remove(&reservation.serial) else {
            return false;
        };
        if actual_wire_bytes < reserved {
            let refund = reserved - actual_wire_bytes;
            self.tokens_bytes = self.tokens_bytes.saturating_add(refund).min(self.burst_cap_bytes);
        } else if actual_wire_bytes > reserved {
            let extra = actual_wire_bytes - reserved;
            self.tokens_bytes = self.tokens_bytes.saturating_sub(extra);
        }
        self.total_actual_bytes = self.total_actual_bytes.saturating_add(actual_wire_bytes);
        self.window_actual_bytes = self.window_actual_bytes.saturating_add(actual_wire_bytes);
        self.measured_window_bytes =
            self.measured_window_bytes.saturating_add(actual_wire_bytes);
        true
    }

    pub fn record_actual_wire_bytes(&mut self, now_ms: u64, actual_wire_bytes: u64) {
        self.refresh(now_ms);
        self.total_actual_bytes = self.total_actual_bytes.saturating_add(actual_wire_bytes);
        self.window_actual_bytes = self.window_actual_bytes.saturating_add(actual_wire_bytes);
        self.measured_window_bytes =
            self.measured_window_bytes.saturating_add(actual_wire_bytes);
    }

    pub fn pause(&mut self, now_ms: u64) {
        self.refresh(now_ms);
        if !self.paused {
            self.paused = true;
            self.last_refill_ms = now_ms;
        } else {
            self.last_refill_ms = now_ms;
        }
    }

    pub fn resume(&mut self, now_ms: u64) {
        self.roll_measured(now_ms);
        if self.paused {
            self.paused = false;
            self.last_refill_ms = now_ms;
            self.window_actual_bytes = 0;
        }
    }
}

impl Default for TelemetryBudget {
    fn default() -> Self {
        Self::new()
    }
}

pub fn worst_case_probe_bytes(format: RecordFormat, page_records: usize) -> u64 {
    let records = page_records.clamp(1, MAX_RECORDS_PER_READ);
    REQUEST_WIRE_BYTES
        .saturating_add(FRAMING_WIRE_BYTES)
        .saturating_add((records * format.record_len()) as u64)
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TargetKey {
    pub reporter_node_id: NodeId,
    pub conv_id: u32,
    pub endpoints: (NodeId, NodeId),
    pub mount: String,
    pub endpoint: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PeerTarget {
    pub reporter_node_id: NodeId,
    pub conv_id: u32,
    pub endpoints: (NodeId, NodeId),
    pub provider_slot: u32,
    pub principal_uid: u32,
    pub policy_seq: u64,
    pub mount: String,
    pub endpoint: String,
    pub format: RecordFormat,
    pub page_records: usize,
}

impl PeerTarget {
    pub fn new(
        reporter_node_id: NodeId,
        conv_id: u32,
        endpoints: (NodeId, NodeId),
        mount: impl Into<String>,
        endpoint: impl Into<String>,
    ) -> Self {
        Self {
            reporter_node_id,
            conv_id,
            endpoints,
            provider_slot: 0,
            principal_uid: 1000,
            policy_seq: 1,
            mount: mount.into(),
            endpoint: endpoint.into(),
            format: RecordFormat::R9ms,
            page_records: DEFAULT_PAGE_RECORDS,
        }
    }

    pub fn with_identity(
        mut self,
        provider_slot: u32,
        principal_uid: u32,
        policy_seq: u64,
    ) -> Self {
        self.provider_slot = provider_slot;
        self.principal_uid = principal_uid;
        self.policy_seq = policy_seq;
        self
    }

    pub fn with_format(mut self, format: RecordFormat) -> Self {
        self.format = format;
        self
    }

    pub fn with_page_records(mut self, page_records: usize) -> Self {
        self.page_records = page_records.clamp(1, MAX_RECORDS_PER_READ);
        self
    }

    pub fn key(&self) -> TargetKey {
        TargetKey {
            reporter_node_id: self.reporter_node_id,
            conv_id: self.conv_id,
            endpoints: self.endpoints,
            mount: self.mount.clone(),
            endpoint: self.endpoint.clone(),
        }
    }

    pub fn valid_page_records(&self) -> usize {
        self.page_records.clamp(1, MAX_RECORDS_PER_READ)
    }

    fn denial_key(&self) -> DenialKey {
        DenialKey {
            target: self.key(),
            provider_slot: self.provider_slot,
            principal_uid: self.principal_uid,
            policy_seq: self.policy_seq,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DenialKey {
    pub target: TargetKey,
    pub provider_slot: u32,
    pub principal_uid: u32,
    pub policy_seq: u64,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct DenialRecord {
    pub denied_at_ms: u64,
    pub attempts: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DropBaseline {
    pub last_drop_count: Option<u32>,
    pub last_policy_seq: Option<u64>,
    pub last_feedback_generation: Option<u64>,
    pub last_observed_ms: Option<u64>,
    pub samples_seen: u64,
    pub discarded_stale_generations: u64,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct HistoryPoint {
    pub observed_at_ms: u64,
    pub drop_count: u32,
    pub policy_seq: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub rx_bps: u64,
    pub tx_bps: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TelemetryRecord {
    R9ms(MeshEdgeStatWire),
    R9cf(CoherentFeedbackRecord),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectedSample {
    pub key: EdgeKey,
    pub reporter_node_id: NodeId,
    pub conv_id: u32,
    pub endpoints: (NodeId, NodeId),
    pub peer_node_id: [u8; 16],
    pub record: TelemetryRecord,
    pub sample: EdgeSample,
    pub provenance: LayoutProvenance,
    pub observed_at_ms: u64,
    pub policy_seq: u64,
    pub prev_drop_count: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectedRow {
    pub key: EdgeKey,
    pub conv_id: u32,
    pub peer_node_id: [u8; 16],
    pub policy_seq: u64,
    pub drop_count: u32,
    pub prev_drop_count: Option<u32>,
    pub provenance: LayoutProvenance,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub inflight_bytes: u32,
    pub feedback_scale_q8: u8,
    pub flags: u32,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CancelReason {
    Quiesce,
    ManualPause,
    Removal,
    PolicyChange,
    OperatorRefresh,
    Timeout,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CollectorOutcome {
    SnapshotComplete { rows: Vec<CollectedRow> },
    Denied,
    Malformed(WireError),
    Timeout,
    Failed,
    Cancelled(CancelReason),
    BudgetDenied,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionMessage {
    pub target: PeerTarget,
    pub generation: u64,
    pub result: CollectorOutcome,
    pub actual_wire_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CancellationLog {
    pub target: TargetKey,
    pub op_id: u64,
    pub generation: u64,
    pub requested_at_ms: u64,
    pub acknowledged_at_ms: u64,
    pub pre_ack_wire_bytes: u64,
    pub teardown_close_bytes: u64,
    pub emissions_after_ack: u64,
    pub reason: CancelReason,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CollectorStats {
    pub probes_submitted: u64,
    pub probes_succeeded: u64,
    pub pages_read: u64,
    pub snapshots_completed: u64,
    pub denied_responses: u64,
    pub malformed_responses: u64,
    pub timeout_responses: u64,
    pub transport_failures: u64,
    pub budget_denials: u64,
    pub stale_snapshot_retries: u64,
    pub stale_queue_drops: u64,
    pub cancellations: u64,
    pub cancellation_deadline_violations: u64,
    pub post_ack_emissions: u64,
    pub suppression_events: u64,
    pub actual_wire_bytes: u64,
    pub reserved_wire_bytes: u64,
    pub pre_ack_cancel_bytes: u64,
    pub teardown_close_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeRequest {
    pub target: PeerTarget,
    pub generation: u64,
    pub offset: u64,
    pub count: u32,
    pub format: RecordFormat,
    pub deadline_ms: u64,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct WireBytes {
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub framing_bytes: u64,
}

impl WireBytes {
    pub const fn new(request_bytes: u64, response_bytes: u64, framing_bytes: u64) -> Self {
        Self { request_bytes, response_bytes, framing_bytes }
    }

    pub const fn total(&self) -> u64 {
        self.request_bytes
            .saturating_add(self.response_bytes)
            .saturating_add(self.framing_bytes)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransportOutcome {
    Pending,
    Success {
        op_id: u64,
        token: SnapshotToken,
        bytes: Vec<u8>,
        wire: WireBytes,
    },
    Denied {
        op_id: u64,
        wire: WireBytes,
    },
    Timeout {
        op_id: u64,
        wire: WireBytes,
    },
    Failed {
        op_id: u64,
        wire: WireBytes,
    },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CancelAck {
    pub op_id: u64,
    pub acknowledged_at_ms: u64,
    pub pre_ack_wire_bytes: u64,
    pub teardown_close_bytes: u64,
    pub emissions_after_ack: u64,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ProbeSubmitError {
    Rejected,
}

pub trait ProbeTransport {
    fn submit(&mut self, request: ProbeRequest, now_ms: u64) -> Result<u64, ProbeSubmitError>;
    fn poll(&mut self, op_id: u64, now_ms: u64) -> TransportOutcome;
    fn cancel(&mut self, op_id: u64, now_ms: u64) -> CancelAck;
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CollectorError {
    PeerLimit,
    UnknownPeer,
    UnauthenticatedPolicyChange,
}

struct QueuedOp {
    target_key: TargetKey,
    generation: u64,
    offset: u64,
    count: u32,
}

struct InFlight {
    op_id: u64,
    request: ProbeRequest,
    reservation: BudgetReservation,
    deadline_ms: u64,
}

struct PeerState {
    target: PeerTarget,
    generation: u64,
    in_flight: Option<InFlight>,
    cursor: PaginationCursor,
    buffered: Vec<TelemetryRecord>,
    buffered_actual_bytes: u64,
    next_due_ms: u64,
    consecutive_failures: u8,
    stale_retries: u8,
}

pub struct Collector {
    budget: TelemetryBudget,
    peers: BTreeMap<TargetKey, PeerState>,
    queued: VecDeque<QueuedOp>,
    completions: VecDeque<CompletionMessage>,
    denied: BTreeMap<DenialKey, DenialRecord>,
    baselines: BTreeMap<(NodeId, u32), DropBaseline>,
    history: BTreeMap<(NodeId, u32), VecDeque<HistoryPoint>>,
    reporter_policy_seq: BTreeMap<NodeId, u64>,
    samples: BTreeMap<EdgeKey, CollectedSample>,
    cancellations: VecDeque<CancellationLog>,
    quiesced: bool,
    manual_paused: bool,
    next_generation: u64,
    poll_interval_ms: u64,
    pub stats: CollectorStats,
}

impl Collector {
    pub fn new() -> Self {
        Self::with_budget(TelemetryBudget::new())
    }

    pub fn with_budget(budget: TelemetryBudget) -> Self {
        Self {
            budget,
            peers: BTreeMap::new(),
            queued: VecDeque::new(),
            completions: VecDeque::new(),
            denied: BTreeMap::new(),
            baselines: BTreeMap::new(),
            history: BTreeMap::new(),
            reporter_policy_seq: BTreeMap::new(),
            samples: BTreeMap::new(),
            cancellations: VecDeque::new(),
            quiesced: false,
            manual_paused: false,
            next_generation: 0,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            stats: CollectorStats::default(),
        }
    }

    pub fn budget(&self) -> &TelemetryBudget {
        &self.budget
    }

    pub fn budget_mut(&mut self) -> &mut TelemetryBudget {
        &mut self.budget
    }

    pub fn set_poll_interval_ms(&mut self, interval_ms: u64) {
        self.poll_interval_ms = interval_ms.max(1);
    }

    pub fn poll_interval_ms(&self) -> u64 {
        self.poll_interval_ms
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn queued_len(&self) -> usize {
        self.queued.len()
    }

    pub fn completions_len(&self) -> usize {
        self.completions.len()
    }

    pub fn samples_len(&self) -> usize {
        self.samples.len()
    }

    pub fn baselines_len(&self) -> usize {
        self.baselines.len()
    }

    pub fn denied_len(&self) -> usize {
        self.denied.len()
    }

    pub fn cancellation_log_len(&self) -> usize {
        self.cancellations.len()
    }

    pub fn samples(&self) -> &BTreeMap<EdgeKey, CollectedSample> {
        &self.samples
    }

    pub fn sample(&self, key: &EdgeKey) -> Option<&CollectedSample> {
        self.samples.get(key)
    }

    pub fn baseline(&self, reporter_node_id: NodeId, conv_id: u32) -> Option<&DropBaseline> {
        self.baselines.get(&(reporter_node_id, conv_id))
    }

    pub fn reporter_policy_seq(&self, reporter_node_id: NodeId) -> Option<u64> {
        self.reporter_policy_seq.get(&reporter_node_id).copied()
    }

    pub fn history_len(&self, reporter_node_id: NodeId, conv_id: u32) -> usize {
        self.history.get(&(reporter_node_id, conv_id)).map_or(0, VecDeque::len)
    }

    pub fn history_point(
        &self,
        reporter_node_id: NodeId,
        conv_id: u32,
    ) -> Option<&HistoryPoint> {
        self.history
            .get(&(reporter_node_id, conv_id))
            .and_then(|points| points.back())
    }

    pub fn completions(&self) -> &VecDeque<CompletionMessage> {
        &self.completions
    }

    pub fn pop_completion(&mut self) -> Option<CompletionMessage> {
        self.completions.pop_front()
    }

    pub fn cancellation_log(&self) -> &VecDeque<CancellationLog> {
        &self.cancellations
    }

    pub fn is_quiesced(&self) -> bool {
        self.quiesced
    }

    pub fn is_manual_paused(&self) -> bool {
        self.manual_paused
    }

    pub fn is_paused(&self) -> bool {
        self.quiesced || self.manual_paused
    }

    pub fn is_denied(&self, key: &TargetKey) -> bool {
        self.peers.get(key).is_some_and(|peer| self.is_target_denied(&peer.target))
    }

    fn is_target_denied(&self, target: &PeerTarget) -> bool {
        self.denied.contains_key(&target.denial_key())
    }

    fn allocate_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.saturating_add(1).max(1);
        self.next_generation
    }

    fn push_completion(
        &mut self,
        target: PeerTarget,
        generation: u64,
        result: CollectorOutcome,
        actual_wire_bytes: u64,
    ) {
        while self.completions.len() >= MAX_COMPLETIONS {
            self.completions.pop_front();
        }
        self.completions.push_back(CompletionMessage {
            target,
            generation,
            result,
            actual_wire_bytes,
        });
    }

    fn push_cancel_log(&mut self, entry: CancellationLog) {
        while self.cancellations.len() >= MAX_CANCEL_LOG {
            self.cancellations.pop_front();
        }
        self.cancellations.push_back(entry);
    }

    pub fn add_peer(&mut self, target: PeerTarget, now_ms: u64) -> Result<(), CollectorError> {
        let key = target.key();
        if let Some(peer) = self.peers.get_mut(&key) {
            // Re-adding the same authenticated target is idempotent; policy and
            // principal changes require the authenticated notification path.
            if peer.target.format != target.format
                || peer.target.valid_page_records() != target.valid_page_records()
            {
                if peer.in_flight.is_none() {
                    peer.target.format = target.format;
                    peer.target.page_records = target.valid_page_records();
                    peer.cursor = PaginationCursor::new(target.format);
                    peer.buffered.clear();
                    peer.buffered_actual_bytes = 0;
                    peer.stale_retries = 0;
                    peer.consecutive_failures = 0;
                }
            }
            return Ok(());
        }
        if self.peers.len() >= MAX_PEERS {
            return Err(CollectorError::PeerLimit);
        }
        let generation = self.allocate_generation();
        let cursor = PaginationCursor::new(target.format);
        let peer = PeerState {
            target,
            generation,
            in_flight: None,
            cursor,
            buffered: Vec::new(),
            buffered_actual_bytes: 0,
            next_due_ms: now_ms,
            consecutive_failures: 0,
            stale_retries: 0,
        };
        self.peers.insert(key, peer);
        Ok(())
    }

    fn invalidate_queued_for(&mut self, key: &TargetKey) {
        let before = self.queued.len();
        self.queued.retain(|op| &op.target_key != key);
        let dropped = before - self.queued.len();
        self.stats.stale_queue_drops = self.stats.stale_queue_drops.saturating_add(dropped as u64);
    }

    fn invalidate_all_queued(&mut self) {
        let dropped = self.queued.len();
        self.queued.clear();
        self.stats.stale_queue_drops = self.stats.stale_queue_drops.saturating_add(dropped as u64);
    }

    fn cancel_inflight(
        &mut self,
        transport: &mut dyn ProbeTransport,
        target: PeerTarget,
        generation: u64,
        inflight: InFlight,
        now_ms: u64,
        reason: CancelReason,
        outcome: CollectorOutcome,
    ) -> u64 {
        let ack = transport.cancel(inflight.op_id, now_ms);
        if ack.acknowledged_at_ms.saturating_sub(now_ms) > CANCEL_ACK_DEADLINE_MS {
            self.stats.cancellation_deadline_violations =
                self.stats.cancellation_deadline_violations.saturating_add(1);
        }
        if ack.emissions_after_ack > 0 {
            self.stats.post_ack_emissions = self
                .stats
                .post_ack_emissions
                .saturating_add(ack.emissions_after_ack);
        }
        let actual = ack
            .pre_ack_wire_bytes
            .saturating_add(ack.teardown_close_bytes);
        self.budget.reconcile(now_ms, inflight.reservation, actual);
        self.stats.actual_wire_bytes = self.stats.actual_wire_bytes.saturating_add(actual);
        self.stats.pre_ack_cancel_bytes = self
            .stats
            .pre_ack_cancel_bytes
            .saturating_add(ack.pre_ack_wire_bytes);
        self.stats.teardown_close_bytes = self
            .stats
            .teardown_close_bytes
            .saturating_add(ack.teardown_close_bytes);
        self.stats.cancellations = self.stats.cancellations.saturating_add(1);
        let key = target.key();
        self.push_cancel_log(CancellationLog {
            target: key,
            op_id: inflight.op_id,
            generation,
            requested_at_ms: now_ms,
            acknowledged_at_ms: ack.acknowledged_at_ms,
            pre_ack_wire_bytes: ack.pre_ack_wire_bytes,
            teardown_close_bytes: ack.teardown_close_bytes,
            emissions_after_ack: ack.emissions_after_ack,
            reason,
        });
        self.push_completion(target, generation, outcome, actual);
        actual
    }

    pub fn remove_peer(
        &mut self,
        transport: &mut dyn ProbeTransport,
        key: &TargetKey,
        now_ms: u64,
    ) -> bool {
        let Some(mut peer) = self.peers.remove(key) else {
            return false;
        };
        self.invalidate_queued_for(key);
        if let Some(inflight) = peer.in_flight.take() {
            let target = peer.target.clone();
            let generation = inflight.request.generation;
            self.cancel_inflight(
                transport,
                target,
                generation,
                inflight,
                now_ms,
                CancelReason::Removal,
                CollectorOutcome::Cancelled(CancelReason::Removal),
            );
        }
        self.denied.retain(|entry, _| entry.target != *key);
        let canonical = EdgeKey::new(
            key.reporter_node_id,
            key.conv_id,
            key.endpoints.0,
            key.endpoints.1,
        );
        self.samples.retain(|sample_key, _| *sample_key != canonical);
        self.baselines.remove(&(key.reporter_node_id, key.conv_id));
        self.history.remove(&(key.reporter_node_id, key.conv_id));
        self.stats.suppression_events = self.stats.suppression_events.saturating_add(1);
        true
    }

    fn pause_internal(
        &mut self,
        transport: &mut dyn ProbeTransport,
        now_ms: u64,
        reason: CancelReason,
    ) {
        self.budget.pause(now_ms);
        self.invalidate_all_queued();
        let keys: Vec<TargetKey> = self.peers.keys().cloned().collect();
        let new_generations: Vec<u64> =
            keys.iter().map(|_| self.allocate_generation()).collect();
        for (key, new_generation) in keys.into_iter().zip(new_generations) {
            let (target, inflight) = {
                let Some(peer) = self.peers.get_mut(&key) else {
                    continue;
                };
                peer.generation = new_generation;
                peer.cursor.reset();
                peer.buffered.clear();
                peer.buffered_actual_bytes = 0;
                peer.stale_retries = 0;
                let target = peer.target.clone();
                let inflight = peer.in_flight.take();
                (target, inflight)
            };
            if let Some(inflight) = inflight {
                let generation = inflight.request.generation;
                self.cancel_inflight(
                    transport,
                    target,
                    generation,
                    inflight,
                    now_ms,
                    reason,
                    CollectorOutcome::Cancelled(reason),
                );
            }
        }
        self.stats.suppression_events = self.stats.suppression_events.saturating_add(1);
    }

    fn resume_internal(&mut self, now_ms: u64) {
        self.budget.resume(now_ms);
        for peer in self.peers.values_mut() {
            if peer.in_flight.is_none() {
                peer.cursor.reset();
                peer.buffered.clear();
                peer.buffered_actual_bytes = 0;
                peer.stale_retries = 0;
                peer.next_due_ms = now_ms;
            }
        }
    }

    pub fn set_quiesced(
        &mut self,
        transport: &mut dyn ProbeTransport,
        now_ms: u64,
        quiesced: bool,
    ) {
        if quiesced {
            if !self.quiesced {
                self.quiesced = true;
                self.pause_internal(transport, now_ms, CancelReason::Quiesce);
            }
        } else if self.quiesced {
            self.quiesced = false;
            if !self.manual_paused {
                self.resume_internal(now_ms);
            }
        }
    }

    pub fn set_manual_pause(
        &mut self,
        transport: &mut dyn ProbeTransport,
        now_ms: u64,
        paused: bool,
    ) {
        if paused {
            if !self.manual_paused {
                self.manual_paused = true;
                if !self.quiesced {
                    self.pause_internal(transport, now_ms, CancelReason::ManualPause);
                } else {
                    self.budget.pause(now_ms);
                }
            }
        } else if self.manual_paused {
            self.manual_paused = false;
            if !self.quiesced {
                self.resume_internal(now_ms);
            }
        }
    }

    pub fn on_authenticated_policy_change(
        &mut self,
        transport: &mut dyn ProbeTransport,
        key: &TargetKey,
        principal_uid: u32,
        provider_slot: u32,
        new_policy_seq: u64,
        now_ms: u64,
    ) -> Result<(), CollectorError> {
        if !self.peers.contains_key(key) {
            return Err(CollectorError::UnknownPeer);
        }
        let new_generation = self.allocate_generation();
        let (target, inflight) = {
            let Some(peer) = self.peers.get_mut(key) else {
                return Err(CollectorError::UnknownPeer);
            };
            if peer.target.principal_uid != principal_uid
                || peer.target.provider_slot != provider_slot
            {
                return Err(CollectorError::UnauthenticatedPolicyChange);
            }
            peer.target.policy_seq = new_policy_seq;
            peer.generation = new_generation;
            peer.cursor.reset();
            peer.buffered.clear();
            peer.buffered_actual_bytes = 0;
            peer.stale_retries = 0;
            peer.consecutive_failures = 0;
            peer.next_due_ms = now_ms;
            let target = peer.target.clone();
            let inflight = peer.in_flight.take();
            (target, inflight)
        };
        self.invalidate_queued_for(key);
        self.denied.retain(|entry, _| entry.target != *key);
        if let Some(inflight) = inflight {
            let generation = inflight.request.generation;
            self.cancel_inflight(
                transport,
                target,
                generation,
                inflight,
                now_ms,
                CancelReason::PolicyChange,
                CollectorOutcome::Cancelled(CancelReason::PolicyChange),
            );
        }
        Ok(())
    }

    pub fn operator_refresh(
        &mut self,
        transport: &mut dyn ProbeTransport,
        key: &TargetKey,
        now_ms: u64,
    ) -> Result<(), CollectorError> {
        if !self.peers_contains(key) {
            return Err(CollectorError::UnknownPeer);
        }
        let new_generation = self.allocate_generation();
        let (target, inflight) = {
            let Some(peer) = self.peers.get_mut(key) else {
                return Err(CollectorError::UnknownPeer);
            };
            peer.generation = new_generation;
            peer.cursor.reset();
            peer.buffered.clear();
            peer.buffered_actual_bytes = 0;
            peer.stale_retries = 0;
            peer.consecutive_failures = 0;
            peer.next_due_ms = now_ms;
            let target = peer.target.clone();
            let inflight = peer.in_flight.take();
            (target, inflight)
        };
        self.invalidate_queued_for(key);
        self.denied.retain(|entry, _| entry.target != *key);
        if let Some(inflight) = inflight {
            let generation = inflight.request.generation;
            self.cancel_inflight(
                transport,
                target,
                generation,
                inflight,
                now_ms,
                CancelReason::OperatorRefresh,
                CollectorOutcome::Cancelled(CancelReason::OperatorRefresh),
            );
        }
        Ok(())
    }

    fn peers_contains(&self, key: &TargetKey) -> bool {
        self.peers.contains_key(key)
    }

    pub fn schedule_due(&mut self, now_ms: u64) {
        if self.is_paused() {
            return;
        }
        let keys: Vec<TargetKey> = self.peers.keys().cloned().collect();
        for key in keys {
            if self.queued.len() >= MAX_QUEUED_WORK {
                break;
            }
            if self.queued.iter().any(|op| op.target_key == key) {
                continue;
            }
            let candidate = {
                let Some(peer) = self.peers.get(&key) else {
                    continue;
                };
                if peer.in_flight.is_some()
                    || peer.next_due_ms > now_ms
                    || self.is_target_denied(&peer.target)
                {
                    None
                } else {
                    Some((
                        peer.generation,
                        peer.cursor.offset(),
                        peer.cursor.next_count(peer.target.valid_page_records()),
                    ))
                }
            };
            let Some((generation, offset, count)) = candidate else {
                continue;
            };
            self.queued.push_back(QueuedOp { target_key: key, generation, offset, count });
        }
    }

    pub fn dispatch_queued(
        &mut self,
        transport: &mut dyn ProbeTransport,
        now_ms: u64,
    ) -> usize {
        let mut submitted = 0usize;
        while let Some(op) = self.queued.pop_front() {
            let valid = {
                let Some(peer) = self.peers.get(&op.target_key) else {
                    self.stats.stale_queue_drops = self.stats.stale_queue_drops.saturating_add(1);
                    continue;
                };
                peer.generation == op.generation
                    && peer.in_flight.is_none()
                    && !self.is_paused()
                    && !self.is_target_denied(&peer.target)
                    && peer.next_due_ms <= now_ms
            };
            if !valid {
                self.stats.stale_queue_drops = self.stats.stale_queue_drops.saturating_add(1);
                continue;
            }
            let target = {
                let Some(peer) = self.peers.get(&op.target_key) else {
                    continue;
                };
                peer.target.clone()
            };
            let worst_case =
                worst_case_probe_bytes(target.format, target.valid_page_records());
            let Some(reservation) = self.budget.reserve(now_ms, worst_case) else {
                self.stats.budget_denials = self.stats.budget_denials.saturating_add(1);
                let retry = now_ms.saturating_add(self.budget.window_ms());
                if let Some(peer) = self.peers.get_mut(&op.target_key) {
                    peer.next_due_ms = retry;
                }
                self.push_completion(
                    target,
                    op.generation,
                    CollectorOutcome::BudgetDenied,
                    0,
                );
                continue;
            };
            let deadline_ms = now_ms.saturating_add(self.deadline_ms_for(&target));
            let request = ProbeRequest {
                target: target.clone(),
                generation: op.generation,
                offset: op.offset,
                count: op.count,
                format: target.format,
                deadline_ms,
            };
            match transport.submit(request.clone(), now_ms) {
                Ok(op_id) => {
                    if let Some(peer) = self.peers.get_mut(&op.target_key) {
                        peer.in_flight = Some(InFlight {
                            op_id,
                            request,
                            reservation,
                            deadline_ms,
                        });
                    }
                    self.stats.probes_submitted =
                        self.stats.probes_submitted.saturating_add(1);
                    self.stats.reserved_wire_bytes =
                        self.stats.reserved_wire_bytes.saturating_add(worst_case);
                    submitted += 1;
                }
                Err(_) => {
                    self.budget.reconcile(now_ms, reservation, 0);
                    self.stats.transport_failures =
                        self.stats.transport_failures.saturating_add(1);
                    let interval = self.poll_interval_ms;
                    if let Some(peer) = self.peers.get_mut(&op.target_key) {
                        peer.next_due_ms = now_ms.saturating_add(interval);
                    }
                    self.push_completion(
                        target,
                        op.generation,
                        CollectorOutcome::Failed,
                        0,
                    );
                }
            }
        }
        submitted
    }

    fn deadline_ms_for(&self, target: &PeerTarget) -> u64 {
        let rtt = target.conv_id as u64;
        let two_rtt = rtt.saturating_mul(2_000).max(30_000_000).min(400_000_000);
        two_rtt / 1_000_000 + self.poll_interval_ms
    }

    fn take_inflight(&mut self, key: &TargetKey) -> Option<(PeerTarget, u64, InFlight)> {
        let peer = self.peers.get_mut(key)?;
        let inflight = peer.in_flight.take()?;
        let generation = inflight.request.generation;
        Some((peer.target.clone(), generation, inflight))
    }

    fn reset_peer_after_failure(&mut self, key: &TargetKey, now_ms: u64, backoff: bool) {
        let interval = self.poll_interval_ms;
        if let Some(peer) = self.peers.get_mut(key) {
            peer.cursor.reset();
            peer.buffered.clear();
            peer.buffered_actual_bytes = 0;
            peer.stale_retries = 0;
            peer.consecutive_failures = peer.consecutive_failures.saturating_add(1).min(4);
            let multiplier = if backoff {
                1u64 << peer.consecutive_failures
            } else {
                1
            };
            peer.next_due_ms = now_ms.saturating_add(interval.saturating_mul(multiplier));
        }
    }

    fn handle_error_outcome(
        &mut self,
        key: &TargetKey,
        now_ms: u64,
        outcome: CollectorOutcome,
        actual_wire_bytes: u64,
        backoff: bool,
        completion: bool,
    ) {
        if matches!(outcome, CollectorOutcome::Malformed(_)) {
            self.stats.malformed_responses =
                self.stats.malformed_responses.saturating_add(1);
        }
        let Some((target, generation)) = self
            .peers
            .get(key)
            .map(|peer| (peer.target.clone(), peer.generation))
        else {
            return;
        };
        self.reset_peer_after_failure(key, now_ms, backoff);
        if completion {
            self.push_completion(target, generation, outcome, actual_wire_bytes);
        }
    }

    fn push_history(&mut self, key: (NodeId, u32), point: HistoryPoint) {
        if !self.history.contains_key(&key) && self.history.len() >= MAX_HISTORY_KEYS {
            if let Some(first) = self.history.keys().next().copied() {
                self.history.remove(&first);
            }
        }
        let history = self.history.entry(key).or_default();
        while history.len() >= MAX_HISTORY_SAMPLES {
            history.pop_front();
        }
        history.push_back(point);
    }

    fn build_r9ms_row(
        &mut self,
        target: &PeerTarget,
        row: &MeshEdgeStatWire,
        now_ms: u64,
    ) -> (EdgeKey, CollectedRow, CollectedSample) {
        let baseline_key = (target.reporter_node_id, row.conv_id);
        let prev_drop_count =
            self.baselines.get(&baseline_key).and_then(|baseline| baseline.last_drop_count);
        let mut baseline =
            self.baselines.get(&baseline_key).cloned().unwrap_or_default();
        if self.baselines.contains_key(&baseline_key) || self.baselines.len() < MAX_BASELINES {
            baseline.last_drop_count = Some(row.drop_count);
            baseline.last_policy_seq = Some(row.policy_seq);
            baseline.last_observed_ms = Some(now_ms);
            baseline.samples_seen = baseline.samples_seen.saturating_add(1);
            self.baselines.insert(baseline_key, baseline);
        }
        self.push_history(
            baseline_key,
            HistoryPoint {
                observed_at_ms: now_ms,
                drop_count: row.drop_count,
                policy_seq: row.policy_seq,
                srtt_us: row.srtt_us,
                rttvar_us: row.rttvar_us,
                rx_bps: row.rx_bps,
                tx_bps: row.tx_bps,
            },
        );
        let reporter_seq = self
            .reporter_policy_seq
            .get(&target.reporter_node_id)
            .copied()
            .unwrap_or(0);
        if !self.reporter_policy_seq.contains_key(&target.reporter_node_id)
            || row.policy_seq >= reporter_seq
        {
            self.reporter_policy_seq
                .insert(target.reporter_node_id, row.policy_seq);
        }
        let key = EdgeKey::new(
            target.reporter_node_id,
            row.conv_id,
            target.endpoints.0,
            target.endpoints.1,
        );
        let multipliers = reconstruct_inspector_r9ms(row, prev_drop_count, false);
        let provenance = map_provenance(multipliers.provenance);
        let sample = EdgeSample {
            reporter_node_id: target.reporter_node_id,
            conv_id: row.conv_id,
            endpoints: key.endpoints,
            srtt_us: row.srtt_us,
            rttvar_us: row.rttvar_us,
            min_rtt_us: row.min_rtt_us,
            rx_bps: row.rx_bps,
            tx_bps: row.tx_bps,
            inflight_bytes: row.inflight_bytes,
            drop_count: row.drop_count,
            prev_drop_count,
            policy_seq: row.policy_seq,
            feedback_scale_q8: row.feedback_scale_q8,
            flags: u32::from(row.state_flags.bits()),
            stale: false,
            provenance_override: Some(provenance),
        };
        let collected_row = CollectedRow {
            key,
            conv_id: row.conv_id,
            peer_node_id: row.peer_node_id,
            policy_seq: row.policy_seq,
            drop_count: row.drop_count,
            prev_drop_count,
            provenance,
            srtt_us: row.srtt_us,
            rttvar_us: row.rttvar_us,
            min_rtt_us: row.min_rtt_us,
            rx_bps: row.rx_bps,
            tx_bps: row.tx_bps,
            inflight_bytes: row.inflight_bytes,
            feedback_scale_q8: row.feedback_scale_q8,
            flags: sample.flags,
        };
        let collected_sample = CollectedSample {
            key,
            reporter_node_id: target.reporter_node_id,
            conv_id: row.conv_id,
            endpoints: key.endpoints,
            peer_node_id: row.peer_node_id,
            record: TelemetryRecord::R9ms(row.clone()),
            sample,
            provenance,
            observed_at_ms: now_ms,
            policy_seq: row.policy_seq,
            prev_drop_count,
        };
        (key, collected_row, collected_sample)
    }

    fn build_r9cf_row(
        &mut self,
        target: &PeerTarget,
        row: &CoherentFeedbackRecord,
        now_ms: u64,
    ) -> Option<(EdgeKey, CollectedRow, CollectedSample)> {
        let baseline_key = (target.reporter_node_id, row.conv_id);
        let existing = self.baselines.get(&baseline_key).cloned().unwrap_or_default();
        if let Some(previous_generation) = existing.last_feedback_generation {
            if row.published_generation <= previous_generation {
                if let Some(baseline) = self.baselines.get_mut(&baseline_key) {
                    baseline.discarded_stale_generations =
                        baseline.discarded_stale_generations.saturating_add(1);
                }
                return None;
            }
        }
        let drop_count = row.total_auth_drops.min(u64::from(u32::MAX)) as u32;
        let mut baseline = existing;
        if self.baselines.contains_key(&baseline_key) || self.baselines.len() < MAX_BASELINES {
            baseline.last_drop_count = Some(drop_count);
            baseline.last_policy_seq = Some(row.policy_seq);
            baseline.last_feedback_generation = Some(row.published_generation);
            baseline.last_observed_ms = Some(now_ms);
            baseline.samples_seen = baseline.samples_seen.saturating_add(1);
            self.baselines.insert(baseline_key, baseline);
        }
        let reporter_seq = self
            .reporter_policy_seq
            .get(&target.reporter_node_id)
            .copied()
            .unwrap_or(0);
        if !self.reporter_policy_seq.contains_key(&target.reporter_node_id)
            || row.policy_seq >= reporter_seq
        {
            self.reporter_policy_seq
                .insert(target.reporter_node_id, row.policy_seq);
        }
        self.push_history(
            baseline_key,
            HistoryPoint {
                observed_at_ms: now_ms,
                drop_count,
                policy_seq: row.policy_seq,
                srtt_us: row.srtt_us,
                rttvar_us: row.rttvar_us,
                rx_bps: 0,
                tx_bps: 0,
            },
        );
        let key = EdgeKey::new(
            target.reporter_node_id,
            row.conv_id,
            target.endpoints.0,
            target.endpoints.1,
        );
        let q8 = encode_anon_q8(row.base_fp10[3]);
        let shaping = row.flags.contains(crate::wire::CoherentFlags::SHAPING_ACTIVE)
            || row.base_fp10.iter().any(|scale| *scale < 1024)
            || row.elastic_fp10.iter().any(|scale| *scale < 1024);
        let expectation = CoherentExpectation::new(
            row.feedback_tick,
            Some(row.prev_drop_count),
            row.window_start_ms,
            row.window_end_ms,
            0,
            0,
        );
        let multipliers = reconstruct_inspector_coherent(row, &expectation, false);
        let provenance = map_provenance(multipliers.provenance);
        let sample = EdgeSample {
            reporter_node_id: target.reporter_node_id,
            conv_id: row.conv_id,
            endpoints: key.endpoints,
            srtt_us: row.srtt_us,
            rttvar_us: row.rttvar_us,
            min_rtt_us: row.min_rtt_us,
            rx_bps: 0,
            tx_bps: 0,
            inflight_bytes: row.inflight_bytes,
            drop_count,
            prev_drop_count: Some(row.prev_drop_count),
            policy_seq: row.policy_seq,
            feedback_scale_q8: q8,
            flags: if shaping { EDGE_FLAG_RBAC_SHAPING } else { 0 },
            stale: false,
            provenance_override: Some(provenance),
        };
        let collected_row = CollectedRow {
            key,
            conv_id: row.conv_id,
            peer_node_id: row.peer_node_id,
            policy_seq: row.policy_seq,
            drop_count,
            prev_drop_count: Some(row.prev_drop_count),
            provenance,
            srtt_us: row.srtt_us,
            rttvar_us: row.rttvar_us,
            min_rtt_us: row.min_rtt_us,
            rx_bps: 0,
            tx_bps: 0,
            inflight_bytes: row.inflight_bytes,
            feedback_scale_q8: q8,
            flags: sample.flags,
        };
        let collected_sample = CollectedSample {
            key,
            reporter_node_id: target.reporter_node_id,
            conv_id: row.conv_id,
            endpoints: key.endpoints,
            peer_node_id: row.peer_node_id,
            record: TelemetryRecord::R9cf(row.clone()),
            sample,
            provenance,
            observed_at_ms: now_ms,
            policy_seq: row.policy_seq,
            prev_drop_count: Some(row.prev_drop_count),
        };
        Some((key, collected_row, collected_sample))
    }

    fn complete_snapshot(&mut self, key: &TargetKey, now_ms: u64) {
        let (target, generation, records, wire_total) = {
            let Some(peer) = self.peers.get_mut(key) else {
                return;
            };
            let target = peer.target.clone();
            let generation = peer.generation;
            let records = std::mem::take(&mut peer.buffered);
            let wire_total = peer.buffered_actual_bytes;
            peer.buffered_actual_bytes = 0;
            peer.cursor.reset();
            peer.stale_retries = 0;
            peer.consecutive_failures = 0;
            (target, generation, records, wire_total)
        };
        let mut rows = Vec::with_capacity(records.len());
        let mut new_samples = Vec::with_capacity(records.len());
        let mut new_keys = BTreeSet::new();
        for record in records {
            let built = match &record {
                TelemetryRecord::R9ms(row) => Some(self.build_r9ms_row(&target, row, now_ms)),
                TelemetryRecord::R9cf(row) => self.build_r9cf_row(&target, row, now_ms),
            };
            match built {
                Some((sample_key, row, sample)) => {
                    new_keys.insert(sample_key);
                    rows.push(row);
                    new_samples.push((sample_key, sample));
                }
                None => {
                    if let TelemetryRecord::R9cf(row) = &record {
                        new_keys.insert(EdgeKey::new(
                            target.reporter_node_id,
                            row.conv_id,
                            target.endpoints.0,
                            target.endpoints.1,
                        ));
                    }
                }
            }
        }
        let stale_keys: Vec<EdgeKey> = self
            .samples
            .keys()
            .filter(|sample_key| {
                sample_key.reporter_node_id == target.reporter_node_id
                    && !new_keys.contains(*sample_key)
            })
            .cloned()
            .collect();
        for stale_key in stale_keys {
            self.samples.remove(&stale_key);
        }
        for (sample_key, sample) in new_samples {
            if !self.samples.contains_key(&sample_key) && self.samples.len() >= MAX_SAMPLES {
                if let Some(first) = self.samples.keys().next().cloned() {
                    self.samples.remove(&first);
                }
            }
            self.samples.insert(sample_key, sample);
        }
        let interval = self.poll_interval_ms;
        if let Some(peer) = self.peers.get_mut(key) {
            peer.next_due_ms = now_ms.saturating_add(interval);
        }
        self.stats.snapshots_completed = self.stats.snapshots_completed.saturating_add(1);
        self.stats.probes_succeeded = self.stats.probes_succeeded.saturating_add(1);
        self.push_completion(
            target,
            generation,
            CollectorOutcome::SnapshotComplete { rows },
            wire_total,
        );
    }

    pub fn poll_in_flight(&mut self, transport: &mut dyn ProbeTransport, now_ms: u64) {
        let polls: Vec<(TargetKey, u64, u64)> = self
            .peers
            .iter()
            .filter_map(|(key, peer)| {
                peer.in_flight
                    .as_ref()
                    .map(|inflight| (key.clone(), inflight.op_id, inflight.deadline_ms))
            })
            .collect();
        for (key, op_id, deadline_ms) in polls {
            let outcome = transport.poll(op_id, now_ms);
            match outcome {
                TransportOutcome::Pending => {
                    if now_ms >= deadline_ms {
                        let Some((target, _generation, inflight)) = self.take_inflight(&key)
                        else {
                            continue;
                        };
                        if inflight.op_id != op_id {
                            continue;
                        }
                        let generation = inflight.request.generation;
                        self.cancel_inflight(
                            transport,
                            target,
                            generation,
                            inflight,
                            now_ms,
                            CancelReason::Timeout,
                            CollectorOutcome::Timeout,
                        );
                        self.stats.timeout_responses =
                            self.stats.timeout_responses.saturating_add(1);
                        self.reset_peer_after_failure(&key, now_ms, true);
                    }
                }
                TransportOutcome::Success { op_id: reply_op, token, bytes, wire } => {
                    if reply_op != op_id {
                        continue;
                    }
                    let Some((target, _generation, inflight)) = self.take_inflight(&key)
                    else {
                        continue;
                    };
                    if inflight.op_id != op_id {
                        continue;
                    }
                    let actual = wire.total();
                    self.budget.reconcile(now_ms, inflight.reservation, actual);
                    self.stats.actual_wire_bytes =
                        self.stats.actual_wire_bytes.saturating_add(actual);
                    let request = inflight.request;
                    if bytes.len() > MAX_RESPONSE_BYTES {
                        self.handle_error_outcome(
                            &key,
                            now_ms,
                            CollectorOutcome::Malformed(WireError::ResponseTooLarge),
                            actual,
                            true,
                            true,
                        );
                        continue;
                    }
                    let decoded = match request.format {
                        RecordFormat::R9ms => decode_r9ms_page(&bytes)
                            .map(|rows| rows.into_iter().map(TelemetryRecord::R9ms).collect()),
                        RecordFormat::R9cf => decode_r9cf_page(&bytes)
                            .map(|rows| rows.into_iter().map(TelemetryRecord::R9cf).collect()),
                    };
                    let records: Vec<TelemetryRecord> = match decoded {
                        Ok(records) => records,
                        Err(err) => {
                            self.handle_error_outcome(
                                &key,
                                now_ms,
                                CollectorOutcome::Malformed(err),
                                actual,
                                true,
                                true,
                            );
                            continue;
                        }
                    };
                    let page_records = target.valid_page_records();
                    let advance = {
                        let Some(peer) = self.peers.get_mut(&key) else {
                            continue;
                        };
                        peer.buffered_actual_bytes =
                            peer.buffered_actual_bytes.saturating_add(actual);
                        peer.cursor.advance(request.offset, token, bytes.len(), page_records)
                    };
                    match advance {
                        Err(WireError::StaleSnapshot) => {
                            self.stats.stale_snapshot_retries =
                                self.stats.stale_snapshot_retries.saturating_add(1);
                            let too_many = {
                                let Some(peer) = self.peers.get_mut(&key) else {
                                    continue;
                                };
                                peer.buffered.clear();
                                peer.buffered_actual_bytes = 0;
                                peer.stale_retries = peer.stale_retries.saturating_add(1);
                                peer.stale_retries > MAX_STALE_RETRIES
                            };
                            if too_many {
                                self.handle_error_outcome(
                                    &key,
                                    now_ms,
                                    CollectorOutcome::Malformed(WireError::StaleSnapshot),
                                    0,
                                    false,
                                    true,
                                );
                            } else if let Some(peer) = self.peers.get_mut(&key) {
                                peer.next_due_ms = now_ms;
                            }
                        }
                        Err(err) => {
                            self.handle_error_outcome(
                                &key,
                                now_ms,
                                CollectorOutcome::Malformed(err),
                                actual,
                                true,
                                true,
                            );
                        }
                        Ok(0) => {
                            self.complete_snapshot(&key, now_ms);
                        }
                        Ok(count) => {
                            let overflow = {
                                let Some(peer) = self.peers.get_mut(&key) else {
                                    continue;
                                };
                                if peer.buffered.len().saturating_add(records.len())
                                    > MAX_SAMPLES
                                    || records.len() != count
                                {
                                    true
                                } else {
                                    peer.buffered.extend(records);
                                    peer.stale_retries = 0;
                                    peer.next_due_ms = now_ms;
                                    false
                                }
                            };
                            if overflow {
                                self.handle_error_outcome(
                                    &key,
                                    now_ms,
                                    CollectorOutcome::Malformed(WireError::TooManyRecords),
                                    actual,
                                    false,
                                    true,
                                );
                            } else {
                                self.stats.pages_read =
                                    self.stats.pages_read.saturating_add(1);
                            }
                        }
                    }
                }
                TransportOutcome::Denied { op_id: reply_op, wire } => {
                    if reply_op != op_id {
                        continue;
                    }
                    let Some((target, generation, inflight)) = self.take_inflight(&key)
                    else {
                        continue;
                    };
                    if inflight.op_id != op_id {
                        continue;
                    }
                    let actual = wire.total();
                    self.budget.reconcile(now_ms, inflight.reservation, actual);
                    self.stats.actual_wire_bytes =
                        self.stats.actual_wire_bytes.saturating_add(actual);
                    self.stats.denied_responses =
                        self.stats.denied_responses.saturating_add(1);
                    while self.denied.len() >= MAX_DENIED_ENTRIES {
                        if let Some(first) = self.denied.keys().next().cloned() {
                            self.denied.remove(&first);
                        } else {
                            break;
                        }
                    }
                    let denial_key = target.denial_key();
                    self.denied
                        .entry(denial_key)
                        .and_modify(|record| {
                            record.denied_at_ms = now_ms;
                            record.attempts = record.attempts.saturating_add(1);
                        })
                        .or_insert(DenialRecord { denied_at_ms: now_ms, attempts: 1 });
                    self.reset_peer_after_failure(&key, now_ms, false);
                    self.push_completion(target, generation, CollectorOutcome::Denied, actual);
                }
                TransportOutcome::Timeout { op_id: reply_op, wire } => {
                    if reply_op != op_id {
                        continue;
                    }
                    let Some((target, generation, inflight)) = self.take_inflight(&key)
                    else {
                        continue;
                    };
                    if inflight.op_id != op_id {
                        continue;
                    }
                    let actual = wire.total();
                    self.budget.reconcile(now_ms, inflight.reservation, actual);
                    self.stats.actual_wire_bytes =
                        self.stats.actual_wire_bytes.saturating_add(actual);
                    self.stats.timeout_responses =
                        self.stats.timeout_responses.saturating_add(1);
                    self.reset_peer_after_failure(&key, now_ms, true);
                    self.push_completion(target, generation, CollectorOutcome::Timeout, actual);
                }
                TransportOutcome::Failed { op_id: reply_op, wire } => {
                    if reply_op != op_id {
                        continue;
                    }
                    let Some((target, generation, inflight)) = self.take_inflight(&key)
                    else {
                        continue;
                    };
                    if inflight.op_id != op_id {
                        continue;
                    }
                    let actual = wire.total();
                    self.budget.reconcile(now_ms, inflight.reservation, actual);
                    self.stats.actual_wire_bytes =
                        self.stats.actual_wire_bytes.saturating_add(actual);
                    self.stats.transport_failures =
                        self.stats.transport_failures.saturating_add(1);
                    self.reset_peer_after_failure(&key, now_ms, true);
                    self.push_completion(target, generation, CollectorOutcome::Failed, actual);
                }
            }
        }
    }

    pub fn step(&mut self, transport: &mut dyn ProbeTransport, now_ms: u64) {
        self.budget.advance(now_ms);
        self.poll_in_flight(transport, now_ms);
        self.schedule_due(now_ms);
        self.dispatch_queued(transport, now_ms);
    }

    pub fn next_due_ms(&self, key: &TargetKey) -> Option<u64> {
        self.peers.get(key).map(|peer| peer.next_due_ms)
    }

    pub fn in_flight(&self, key: &TargetKey) -> bool {
        self.peers.get(key).is_some_and(|peer| peer.in_flight.is_some())
    }

    pub fn peer_generation(&self, key: &TargetKey) -> Option<u64> {
        self.peers.get(key).map(|peer| peer.generation)
    }

    pub fn buffered_rows(&self, key: &TargetKey) -> usize {
        self.peers.get(key).map_or(0, |peer| peer.buffered.len())
    }

    pub fn queued_generations(&self) -> Vec<(TargetKey, u64)> {
        self.queued
            .iter()
            .map(|op| (op.target_key.clone(), op.generation))
            .collect()
    }
}

fn map_provenance(provenance: ds::gcra::ReconstructionProvenance) -> LayoutProvenance {
    match provenance {
        ds::gcra::ReconstructionProvenance::Synchronized => LayoutProvenance::Synchronized,
        ds::gcra::ReconstructionProvenance::ColdAnchored => LayoutProvenance::ColdAnchored,
        ds::gcra::ReconstructionProvenance::UnknownDrops => LayoutProvenance::UnknownDrops,
        ds::gcra::ReconstructionProvenance::Stale => LayoutProvenance::Stale,
        ds::gcra::ReconstructionProvenance::ConservativeAnchor => {
            LayoutProvenance::ConservativeAnchor
        }
    }
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FixturePacketKind {
    Request,
    Reply,
    Retransmit,
    Timer,
    TeardownClose,
}

impl FixturePacketKind {
    pub fn is_telemetry(self) -> bool {
        !matches!(self, Self::TeardownClose)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FixturePacket {
    pub at_ms: u64,
    pub op_id: u64,
    pub kind: FixturePacketKind,
    pub bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FixtureScript {
    pub format: RecordFormat,
    pub rows: Vec<Vec<u8>>,
    pub token: SnapshotToken,
    pub deny: bool,
    pub timeout: bool,
    pub malformed: bool,
    pub pending_ms: u64,
    pub request_bytes: u64,
    pub framing_bytes: u64,
    pub close_bytes: u64,
    pub retransmit_every_ms: u64,
}

impl FixtureScript {
    pub fn r9ms(rows: &[MeshEdgeStatWire]) -> Self {
        let encoded = rows
            .iter()
            .map(|row| encode_r9ms(row).expect("fixture row"))
            .collect::<Vec<Vec<u8>>>();
        let mut script = Self::empty(RecordFormat::R9ms);
        script.rows = encoded;
        script
    }

    pub fn r9cf(rows: &[CoherentFeedbackRecord]) -> Self {
        let encoded = rows
            .iter()
            .map(|row| row.encode().expect("fixture coherent row").to_vec())
            .collect::<Vec<Vec<u8>>>();
        let mut script = Self::empty(RecordFormat::R9cf);
        script.rows = encoded;
        script
    }

    pub fn empty(format: RecordFormat) -> Self {
        Self {
            format,
            rows: Vec::new(),
            token: SnapshotToken::new(1, 1),
            deny: false,
            timeout: false,
            malformed: false,
            pending_ms: 0,
            request_bytes: REQUEST_WIRE_BYTES,
            framing_bytes: FRAMING_WIRE_BYTES,
            close_bytes: 28,
            retransmit_every_ms: 0,
        }
    }

    pub fn record_len(&self) -> usize {
        self.format.record_len()
    }
}

#[derive(Clone, Debug)]
struct FixtureOp {
    script: FixtureScript,
    ready_at_ms: u64,
    wire: WireBytes,
    token: SnapshotToken,
    response: Option<Vec<u8>>,
    last_timer_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct FixtureTransport {
    scripts: BTreeMap<TargetKey, FixtureScript>,
    ops: BTreeMap<u64, FixtureOp>,
    next_op_id: u64,
    ledger: VecDeque<FixturePacket>,
    pub ledger_cap: usize,
    pub cancel_ack_delay_ms: u64,
}

impl FixtureTransport {
    pub fn new() -> Self {
        Self {
            scripts: BTreeMap::new(),
            ops: BTreeMap::new(),
            next_op_id: 1,
            ledger: VecDeque::new(),
            ledger_cap: 4096,
            cancel_ack_delay_ms: 0,
        }
    }

    pub fn set_script(&mut self, key: TargetKey, script: FixtureScript) {
        self.scripts.insert(key, script);
    }

    pub fn script(&self, key: &TargetKey) -> Option<&FixtureScript> {
        self.scripts.get(key)
    }

    pub fn script_mut(&mut self, key: &TargetKey) -> Option<&mut FixtureScript> {
        self.scripts.get_mut(key)
    }

    pub fn bump_generation(
        &mut self,
        key: &TargetKey,
        policy_generation: u64,
        row_generation: u64,
    ) {
        if let Some(script) = self.scripts.get_mut(key) {
            script.token = SnapshotToken::new(policy_generation, row_generation);
        }
    }

    pub fn active_ops(&self) -> usize {
        self.ops.len()
    }

    pub fn ledger(&self) -> &VecDeque<FixturePacket> {
        &self.ledger
    }

    fn record_packet(&mut self, packet: FixturePacket) {
        while self.ledger.len() >= self.ledger_cap {
            self.ledger.pop_front();
        }
        self.ledger.push_back(packet);
    }

    pub fn telemetry_emissions_after_ms(&self, t_ms: u64) -> u64 {
        self.ledger
            .iter()
            .filter(|packet| packet.at_ms >= t_ms && packet.kind.is_telemetry())
            .count() as u64
    }

    pub fn teardown_close_bytes_after_ms(&self, t_ms: u64) -> u64 {
        self.ledger
            .iter()
            .filter(|packet| {
                packet.at_ms >= t_ms && packet.kind == FixturePacketKind::TeardownClose
            })
            .map(|packet| packet.bytes)
            .sum()
    }

    pub fn advance_time(&mut self, now_ms: u64) {
        let op_ids: Vec<u64> = self.ops.keys().copied().collect();
        for op_id in op_ids {
            let timer_due = {
                let Some(op) = self.ops.get(&op_id) else {
                    continue;
                };
                if op.script.retransmit_every_ms == 0 {
                    false
                } else {
                    let last = op.last_timer_ms.unwrap_or(now_ms);
                    now_ms.saturating_sub(last) >= op.script.retransmit_every_ms
                }
            };
            if timer_due {
                if let Some(op) = self.ops.get_mut(&op_id) {
                    op.last_timer_ms = Some(now_ms);
                }
                self.record_packet(FixturePacket {
                    at_ms: now_ms,
                    op_id,
                    kind: FixturePacketKind::Timer,
                    bytes: 0,
                });
            }
        }
    }
}

impl Default for FixtureTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ProbeTransport for FixtureTransport {
    fn submit(&mut self, request: ProbeRequest, now_ms: u64) -> Result<u64, ProbeSubmitError> {
        let key = request.target.key();
        let Some(script) = self.scripts.get(&key).cloned() else {
            return Err(ProbeSubmitError::Rejected);
        };
        let op_id = self.next_op_id;
        self.next_op_id = self.next_op_id.saturating_add(1).max(1);
        let record_len = script.record_len();
        let response = if script.malformed {
            Some(vec![0u8; record_len])
        } else if script.deny || script.timeout {
            None
        } else {
            let start = (request.offset / record_len as u64) as usize;
            let requested = (request.count as usize) / record_len;
            if start >= script.rows.len() {
                Some(Vec::new())
            } else {
                let end = start.saturating_add(requested).min(script.rows.len());
                let mut out = Vec::new();
                for row in &script.rows[start..end] {
                    out.extend_from_slice(row);
                }
                Some(out)
            }
        };
        let response_bytes = response.as_ref().map_or(0, Vec::len) as u64;
        let wire = WireBytes::new(
            script.request_bytes,
            response_bytes,
            script.framing_bytes,
        );
        let token = script.token;
        let ready_at_ms = now_ms.saturating_add(script.pending_ms);
        let request_wire_bytes = script
            .request_bytes
            .saturating_add(script.framing_bytes);
        self.record_packet(FixturePacket {
            at_ms: now_ms,
            op_id,
            kind: FixturePacketKind::Request,
            bytes: request_wire_bytes,
        });
        self.ops.insert(
            op_id,
            FixtureOp {
                script,
                ready_at_ms,
                wire,
                token,
                response,
                last_timer_ms: Some(now_ms),
            },
        );
        Ok(op_id)
    }

    fn poll(&mut self, op_id: u64, now_ms: u64) -> TransportOutcome {
        let Some(op) = self.ops.get(&op_id) else {
            return TransportOutcome::Failed {
                op_id,
                wire: WireBytes::default(),
            };
        };
        if now_ms < op.ready_at_ms {
            return TransportOutcome::Pending;
        }
        let op = self.ops.remove(&op_id).expect("checked");
        if op.script.deny {
            return TransportOutcome::Denied { op_id, wire: op.wire };
        }
        if op.script.timeout {
            return TransportOutcome::Timeout { op_id, wire: op.wire };
        }
        let bytes = op.response.unwrap_or_default();
        self.record_packet(FixturePacket {
            at_ms: now_ms,
            op_id,
            kind: FixturePacketKind::Reply,
            bytes: bytes.len() as u64,
        });
        TransportOutcome::Success {
            op_id,
            token: op.token,
            bytes,
            wire: op.wire,
        }
    }

    fn cancel(&mut self, op_id: u64, now_ms: u64) -> CancelAck {
        let op = self.ops.remove(&op_id);
        let close_bytes = op.as_ref().map_or(0, |op| op.script.close_bytes);
        let pre_ack_wire_bytes: u64 = if op.is_some() {
            self.ledger
                .iter()
                .filter(|packet| {
                    packet.op_id == op_id && packet.kind != FixturePacketKind::TeardownClose
                })
                .map(|packet| packet.bytes)
                .sum()
        } else {
            0
        };
        let ack_delay = self.cancel_ack_delay_ms.min(CANCEL_ACK_DEADLINE_MS);
        let acknowledged_at_ms = now_ms.saturating_add(ack_delay);
        if close_bytes > 0 {
            self.record_packet(FixturePacket {
                at_ms: acknowledged_at_ms,
                op_id,
                kind: FixturePacketKind::TeardownClose,
                bytes: close_bytes,
            });
        }
        CancelAck {
            op_id,
            acknowledged_at_ms,
            pre_ack_wire_bytes,
            teardown_close_bytes: close_bytes,
            emissions_after_ack: 0,
        }
    }
}

