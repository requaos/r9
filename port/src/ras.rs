//! RAS callback wire types and event ring foundations (P3; spec §6).
//!
//! These locked types are the shared contract between the transport codec,
//! the bounded client ring and the producer hooks.  P0 does not enable the
//! feature; P3 wires these types to opcodes 140/141 and `FEAT_RAS_CALLBACKS`.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::mcslock::{Lock, LockNode};

/// The fixed encrypted `Tfault_event` body length.
pub const RAS_EVENT_BODY_LEN: usize = 60;
/// The fixed encrypted `Rfault_ack` body length.
pub const RFAULT_ACK_BODY_LEN: usize = 9;

/// Default bounded client event ring capacity.
pub const RAS_RING_DEFAULT_CAPACITY: usize = 64;

/// Open-mode bit selecting the versioned binary producer view (OBIN-01).
/// It lives outside the Plan 9 access/flags bits and is latched per open.
pub const O_BINARY: u32 = 1 << 30;

/// The per-open OBIN format state selected at open time, never per read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenFormat {
    /// The unchanged default ASCII view.
    #[default]
    Ascii,
    /// Versioned binary producer view (currently version 1).
    Binary {
        /// Wire codec version negotiated at open.
        version: u16,
    },
}

impl OpenFormat {
    /// The first versioned binary format.
    pub const BINARY_V1: OpenFormat = OpenFormat::Binary { version: 1 };

    /// Select the format from an open-time `EXT_OBINARY` marker.
    pub const fn from_obinary(obinary: bool) -> OpenFormat {
        if obinary {
            OpenFormat::BINARY_V1
        } else {
            OpenFormat::Ascii
        }
    }

    /// Decode the format latch carried in an open mode word.
    pub const fn from_open_mode(mode: u32) -> OpenFormat {
        if is_obinary_mode(mode) {
            OpenFormat::BINARY_V1
        } else {
            OpenFormat::Ascii
        }
    }

    /// Whether this format is binary.
    pub const fn is_binary(self) -> bool {
        matches!(self, OpenFormat::Binary { .. })
    }

    /// The binary codec version, or zero for the ASCII view.
    pub const fn version(self) -> u16 {
        match self {
            OpenFormat::Ascii => 0,
            OpenFormat::Binary { version } => version,
        }
    }

    /// Set or clear the open-mode binary latch.
    pub const fn apply_open_mode(self, mode: u32) -> u32 {
        if self.is_binary() {
            mode | O_BINARY
        } else {
            mode & !O_BINARY
        }
    }
}

/// Whether an open mode word requested the binary format.
pub const fn is_obinary_mode(mode: u32) -> bool {
    mode & O_BINARY != 0
}

/// RAS event kinds (spec §6.1).
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasEventKind {
    /// Link/NIC degraded.
    LinkDegraded = 1,
    /// Correctable-memory threshold.
    CorrectableMemory = 2,
    /// Thermal/power throttle.
    ThermalPower = 3,
    /// Task migration.
    TaskMigration = 4,
    /// Sticky writeback error.
    WritebackError = 5,
}

impl RasEventKind {
    /// Decode a wire kind.
    pub const fn from_u16(value: u16) -> Option<RasEventKind> {
        match value {
            1 => Some(RasEventKind::LinkDegraded),
            2 => Some(RasEventKind::CorrectableMemory),
            3 => Some(RasEventKind::ThermalPower),
            4 => Some(RasEventKind::TaskMigration),
            5 => Some(RasEventKind::WritebackError),
            _ => None,
        }
    }
}

/// RAS severities (spec §6.1).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasSeverity {
    /// Informational.
    Info = 0,
    /// Warning.
    Warning = 1,
    /// Critical.
    Critical = 2,
    /// Fatal.
    Fatal = 3,
}

impl RasSeverity {
    /// Decode a wire severity.
    pub const fn from_u8(value: u8) -> Option<RasSeverity> {
        match value {
            0 => Some(RasSeverity::Info),
            1 => Some(RasSeverity::Warning),
            2 => Some(RasSeverity::Critical),
            3 => Some(RasSeverity::Fatal),
            _ => None,
        }
    }

    /// True for critical/fatal events (ring overflow policy).
    pub const fn is_critical(self) -> bool {
        matches!(self, RasSeverity::Critical | RasSeverity::Fatal)
    }
}

/// One decoded `Tfault_event` body (60 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasEvent {
    /// Event kind.
    pub event_kind: RasEventKind,
    /// Severity.
    pub severity: RasSeverity,
    /// Affected resource id.
    pub affected_id: u32,
    /// Authenticated source node id.
    pub source_node_id: [u8; 16],
    /// Monotonic sequence within the source boot and subscription epoch.
    pub event_seq: u64,
    /// Informational Unix-epoch wall-clock nanoseconds, or 0.
    pub timestamp_ns: u64,
    /// Relative estimate from emission, or `u64::MAX` when absent.
    pub eta_ns: u64,
    /// Process id, or `u32::MAX` for non-process-specific events.
    pub pid: u32,
    /// Process generation (must be 0 when `pid == u32::MAX`).
    pub proc_gen: u64,
}

impl RasEvent {
    /// Validate the semantic constraints that are not encoded in the Rust
    /// enum types (spec §6.1).
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.pid == u32::MAX && self.proc_gen != 0 {
            return Err("ras: non-process event carries a process generation");
        }
        Ok(())
    }

    /// Encode the exact 60-byte encrypted body.
    pub fn encode(&self) -> [u8; RAS_EVENT_BODY_LEN] {
        let mut out = [0u8; RAS_EVENT_BODY_LEN];
        out[0..2].copy_from_slice(&(self.event_kind as u16).to_le_bytes());
        out[2] = self.severity as u8;
        out[3] = 0;
        out[4..8].copy_from_slice(&self.affected_id.to_le_bytes());
        out[8..24].copy_from_slice(&self.source_node_id);
        out[24..32].copy_from_slice(&self.event_seq.to_le_bytes());
        out[32..40].copy_from_slice(&self.timestamp_ns.to_le_bytes());
        out[40..48].copy_from_slice(&self.eta_ns.to_le_bytes());
        out[48..52].copy_from_slice(&self.pid.to_le_bytes());
        out[52..60].copy_from_slice(&self.proc_gen.to_le_bytes());
        out
    }

    /// Decode and validate an exact 60-byte body.
    pub fn decode(body: &[u8]) -> Result<RasEvent, &'static str> {
        let bytes: &[u8; RAS_EVENT_BODY_LEN] =
            body.try_into().map_err(|_| "ras: event body is not 60 bytes")?;
        let kind_raw = u16::from_le_bytes(bytes[0..2].try_into().expect("2"));
        let event_kind = RasEventKind::from_u16(kind_raw).ok_or("ras: invalid event kind")?;
        let severity = RasSeverity::from_u8(bytes[2]).ok_or("ras: invalid severity")?;
        if bytes[3] != 0 {
            return Err("ras: reserved event byte is nonzero");
        }
        let pid = u32::from_le_bytes(bytes[48..52].try_into().expect("4"));
        let proc_gen = u64::from_le_bytes(bytes[52..60].try_into().expect("8"));
        if pid == u32::MAX && proc_gen != 0 {
            return Err("ras: non-process event carries a process generation");
        }
        Ok(RasEvent {
            event_kind,
            severity,
            affected_id: u32::from_le_bytes(bytes[4..8].try_into().expect("4")),
            source_node_id: bytes[8..24].try_into().expect("16"),
            event_seq: u64::from_le_bytes(bytes[24..32].try_into().expect("8")),
            timestamp_ns: u64::from_le_bytes(bytes[32..40].try_into().expect("8")),
            eta_ns: u64::from_le_bytes(bytes[40..48].try_into().expect("8")),
            pid,
            proc_gen,
        })
    }
}

/// Validate that an event's source node matches the authenticated peer.
pub fn validate_source_node(
    event: &RasEvent,
    authenticated_peer: Option<[u8; 16]>,
) -> Result<(), &'static str> {
    match authenticated_peer {
        Some(peer) if peer == event.source_node_id => Ok(()),
        _ => Err("ras: source_node_id does not match the authenticated peer"),
    }
}

/// The result of classifying an incoming event sequence for dedup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasIngest {
    /// A new monotonic event.
    New,
    /// An already-seen `(epoch, source, seq)` duplicate.
    Duplicate,
    /// A sequence behind the source's accepted high-water mark.
    Stale,
}

struct SourceSeq {
    epoch: u16,
    last_seq: u64,
    seen: BTreeSet<u64>,
}

/// Bounded per-source sequence deduplication state.
pub struct RasDedup {
    sources: BTreeMap<[u8; 16], SourceSeq>,
}

impl RasDedup {
    /// Build empty deduplication state.
    pub fn new() -> RasDedup {
        RasDedup { sources: BTreeMap::new() }
    }

    /// Reset all source/epoch state (new subscription).
    pub fn clear(&mut self) {
        self.sources.clear();
    }

    /// Classify one incoming event against `(epoch, source, seq)`.
    pub fn classify(&mut self, epoch: u16, source: [u8; 16], seq: u64) -> RasIngest {
        let Some(state) = self.sources.get_mut(&source) else {
            let mut seen = BTreeSet::new();
            seen.insert(seq);
            self.sources.insert(source, SourceSeq { epoch, last_seq: seq, seen });
            return RasIngest::New;
        };
        if state.epoch != epoch {
            state.epoch = epoch;
            state.last_seq = seq;
            state.seen.clear();
            state.seen.insert(seq);
            return RasIngest::New;
        }
        if state.seen.contains(&seq) {
            return RasIngest::Duplicate;
        }
        if seq <= state.last_seq {
            return RasIngest::Stale;
        }
        state.last_seq = seq;
        state.seen.insert(seq);
        while state.seen.len() > 128 {
            let Some(first) = state.seen.iter().next().copied() else { break };
            state.seen.remove(&first);
        }
        RasIngest::New
    }
}

impl Default for RasDedup {
    fn default() -> Self {
        Self::new()
    }
}

/// The status in an `Rfault_ack` body (spec §6.1).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasAckStatus {
    /// Accepted, including a duplicate.
    Accepted = 0,
    /// Invalid event.
    Invalid = 1,
    /// Stale sequence.
    Stale = 2,
}

impl RasAckStatus {
    /// Decode a wire status.
    pub const fn from_u8(value: u8) -> Option<RasAckStatus> {
        match value {
            0 => Some(RasAckStatus::Accepted),
            1 => Some(RasAckStatus::Invalid),
            2 => Some(RasAckStatus::Stale),
            _ => None,
        }
    }
}

/// One decoded `Rfault_ack` body (9 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasAck {
    /// Acknowledged event sequence.
    pub event_seq: u64,
    /// Validation status.
    pub status: RasAckStatus,
}

impl RasAck {
    /// Encode the exact 9-byte body.
    pub fn encode(&self) -> [u8; RFAULT_ACK_BODY_LEN] {
        let mut out = [0u8; RFAULT_ACK_BODY_LEN];
        out[0..8].copy_from_slice(&self.event_seq.to_le_bytes());
        out[8] = self.status as u8;
        out
    }

    /// Decode an exact 9-byte body.
    pub fn decode(body: &[u8]) -> Result<RasAck, &'static str> {
        let bytes: &[u8; RFAULT_ACK_BODY_LEN] =
            body.try_into().map_err(|_| "ras: ack body is not 9 bytes")?;
        let status = RasAckStatus::from_u8(bytes[8]).ok_or("ras: invalid ack status")?;
        Ok(RasAck {
            event_seq: u64::from_le_bytes(bytes[0..8].try_into().expect("8")),
            status,
        })
    }
}

/// One fixed 60-byte userland event record.
pub type RasEventRecord = [u8; RAS_EVENT_BODY_LEN];

/// A session/server Control producer that can deliver a local RAS event.
pub trait RasSink: Send + Sync {
    /// Queue one event on Control; true when it was accepted by the sink.
    fn deliver_ras_event(&self, event: RasEvent) -> bool;
}

static RAS_SINKS: Lock<Vec<Weak<dyn RasSink>>> = Lock::new("ras-sinks", Vec::new());

/// Register a proactive RAS event sink (weak; dropped with its owner).
pub fn register_ras_sink(sink: Arc<dyn RasSink>) -> bool {
    let node = LockNode::new();
    let mut sinks = RAS_SINKS.lock(&node);
    sinks.retain(|weak| weak.strong_count() > 0);
    if sinks.iter().filter_map(Weak::upgrade).any(|existing| Arc::ptr_eq(&existing, &sink)) {
        return false;
    }
    sinks.push(Arc::downgrade(&sink));
    true
}

/// Producer hook: publish one local RAS event to the active subscription
/// fanout.  Returns true when at least one subscribed session accepted it.
pub fn publish_local_event(event: RasEvent) -> bool {
    if event.validate().is_err() {
        return false;
    }
    let sinks: Vec<Arc<dyn RasSink>> = {
        let node = LockNode::new();
        let mut list = RAS_SINKS.lock(&node);
        list.retain(|weak| weak.strong_count() > 0);
        list.iter().filter_map(Weak::upgrade).collect()
    };
    let mut accepted = false;
    for sink in sinks {
        if sink.deliver_ras_event(event) {
            accepted = true;
        }
    }
    accepted
}

static WRITEBACK_EVENT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Publish one non-process-specific sticky writeback error (`kind = 5`,
/// spec §6.1, §7.4) through the local RAS fanout.
pub fn publish_writeback_error(affected_id: u32, source_node_id: [u8; 16]) -> bool {
    let event = RasEvent {
        event_kind: RasEventKind::WritebackError,
        severity: RasSeverity::Critical,
        affected_id,
        source_node_id,
        event_seq: WRITEBACK_EVENT_SEQ.fetch_add(1, Ordering::AcqRel),
        timestamp_ns: 0,
        eta_ns: u64::MAX,
        pid: u32::MAX,
        proc_gen: 0,
    };
    publish_local_event(event)
}

/// Bounded client event ring implementing the locked overflow policy.
pub struct RasEventRing {
    capacity: usize,
    events: VecDeque<RasEvent>,
    overflow_count: u64,
}

impl RasEventRing {
    /// Build a bounded ring with `capacity` events.
    pub fn new(capacity: usize) -> RasEventRing {
        RasEventRing {
            capacity: capacity.max(1),
            events: VecDeque::new(),
            overflow_count: 0,
        }
    }

    /// The configured ring capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of queued events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// True when the ring holds no events.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The persistent overflow counter.
    pub fn overflow_count(&self) -> u64 {
        self.overflow_count
    }

    /// Enqueue one event, applying the locked oldest-info/warning or oldest
    /// event discard policy when full.  The caller deduplicates event
    /// sequences before calling.
    pub fn push(&mut self, event: RasEvent) {
        if self.events.len() < self.capacity {
            self.events.push_back(event);
            return;
        }
        self.overflow_count = self.overflow_count.saturating_add(1);
        let victim = self.events.iter().position(|queued| !queued.severity.is_critical());
        if let Some(index) = victim {
            self.events.remove(index);
            self.events.push_back(event);
            return;
        }
        if !event.severity.is_critical() {
            return;
        }
        self.events.pop_front();
        self.events.push_back(event);
    }

    /// Iterate over queued events in arrival order.
    pub fn iter(&self) -> impl Iterator<Item = &RasEvent> {
        self.events.iter()
    }

    /// Snapshot the queued events in arrival order.
    pub fn snapshot(&self) -> Vec<RasEvent> {
        self.events.iter().copied().collect()
    }

    /// Snapshot the queued events as fixed 60-byte wire records.
    pub fn event_records(&self) -> Vec<RasEventRecord> {
        self.events.iter().map(|event| event.encode()).collect()
    }

    /// Drain all queued events in arrival order.
    pub fn drain_all(&mut self) -> Vec<RasEvent> {
        self.events.drain(..).collect()
    }
}
