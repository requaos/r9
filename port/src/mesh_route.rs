//! mesh_route — authenticated multipath UDP mesh-overlay routing
//! (`MeshRouteHeader`, locked specification §4).
//!
//! One [`MeshPeer`] owns an established [`Session`] and a fixed-capacity
//! [`RouteTable`] of at most [`MAX_ROUTES`] authenticated `(address, port)`
//! endpoints.  Incoming datagrams carry the 40-byte cleartext route shim; the
//! sealed payload is opened with the session's two-stage MAC verification.
//! Only a datagram that passes **both** stages may admit or rebind an
//! endpoint.  The outer route header remains an untrusted routing hint.
//!
//! `path_epoch_le` in the outer header is exclusively the truncated rekey
//! generation (`Session::generation() as u16`).  Route health, failover and
//! endpoint movement use the separate local [`MeshPeer::route_epoch`] and
//! never move `path_epoch_le`.
//!
//! BulkPage multipath is feature-gated on `FEAT_MULTIPATH`; Metadata and
//! Control traffic keeps its primary-route behavior unchanged.
//!
//! `#[forbid(unsafe_code)]`.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::lane::MeshLane;
use ds::rate_ring::{RateAccumulatorRing, RateRingSnapshot};

use crate::chan::ingress::{self, IngressReject, IngressStage};
use crate::chan::reliability::{RttEstimator, StreamOutstanding};
use crate::chan::transport::{Closed, SealError, Session, TimerPacketKind};
use crate::chan::tlv::Exts;
use crate::chan::wire::{Header, MeshRouteHeader, Unverified};
use crate::chan::{HEADER_LEN, MESH_ROUTE_HDR_LEN};
use crate::features::FEAT_MULTIPATH;
use crate::Result;

/// Fixed maximum number of authenticated routes per `MeshPeer` (spec §4).
pub const MAX_ROUTES: usize = 4;
/// Public alias for the shared multipath route table.
pub type MeshRouteTable = RouteTable;
/// Local route identifier (`0..MAX_ROUTES`).
pub type RouteId = u8;
/// Consecutive failures at which a route is marked degraded.
pub const ROUTE_DEGRADE_FAILURES: u32 = 1;
/// Consecutive failures at which a route is marked failed.
pub const ROUTE_FAIL_FAILURES: u32 = 3;
/// Bound on consecutive failure counters.
pub const ROUTE_MAX_CONSECUTIVE_FAILURES: u32 = 255;
/// Upper bound on one per-route RTT sample, in milliseconds.
pub const ROUTE_RTT_MAX_SAMPLE_MS: u64 = 60_000;
/// Bound on distinct stream/RPC affinity records.
pub const ROUTE_AFFINITY_MAX: usize = 256;

/// Why a mesh datagram was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshRouteError {
    /// The outer route shim or datagram framing was invalid.
    Route(&'static str),
    /// The sealed inner packet failed transport ingress at a detailed stage.
    Ingress(IngressReject),
}

/// Why a route-aware BulkPage seal was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteSealError {
    /// The session or send direction is closed.
    Closed,
    /// The global P1 sequence or retained-byte window is exhausted.
    Backpressure,
    /// The stream/RPC already has one unacknowledged data frame.
    StreamBusy,
    /// No healthy route exists for the affinity.
    NoHealthyRoute,
}

/// One peer's UDP endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Endpoint {
    /// The native IPv6 or IPv4-mapped IPv6 address.
    pub addr: [u8; 16],
    /// The UDP source/destination port.
    pub port: u16,
}

impl Endpoint {
    /// A new endpoint.
    pub fn new(addr: [u8; 16], port: u16) -> Endpoint {
        Endpoint { addr, port }
    }
}

/// Per-route health state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteHealth {
    /// Healthy and eligible for scheduling.
    Healthy,
    /// Degraded after payload/timeout failures; avoided for new affinity.
    Degraded,
    /// Failed; never selected while an alternate exists.
    Failed,
}

/// Kind of route failure recorded in health counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteFailureKind {
    /// A Stage-1-valid payload failed Stage-2 authentication.
    Payload,
    /// A retained BulkPage frame's retransmission timer expired.
    Timeout,
}

/// Saturating per-route counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouteCounters {
    /// Datagrams sealed and sent on this route.
    pub sent: u64,
    /// Authenticated inbound datagrams admitted on this route.
    pub received: u64,
    /// Retransmitted BulkPage datagrams resent on this route.
    pub retransmits: u64,
    /// Consecutive-visible timeout failures recorded for this route.
    pub timeout_failures: u64,
    /// Payload MAC failures recorded for this route.
    pub payload_failures: u64,
    /// Health transitions into Degraded.
    pub degraded_transitions: u64,
    /// Health transitions into Failed.
    pub failed_transitions: u64,
}

/// Public immutable snapshot of one route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteInfo {
    /// Local route id.
    pub id: RouteId,
    /// Peer endpoint.
    pub endpoint: Endpoint,
    /// Current health.
    pub health: RouteHealth,
    /// Local route/health/failover epoch.
    pub route_epoch: u16,
    /// Smoothed RTT sample, if any.
    pub rtt_ms: Option<u64>,
    /// RTT variance in milliseconds.
    pub rttvar_ms: u64,
    /// Current base RTO in milliseconds.
    pub base_rto_ms: u64,
    /// Number of bounded RTT samples observed.
    pub rtt_samples: u32,
    /// Consecutive payload/timeout failures.
    pub consecutive_failures: u32,
    /// Bounded counters.
    pub counters: RouteCounters,
    /// Last authenticated receive time.
    pub last_rx_ms: u64,
    /// Last send time.
    pub last_tx_ms: u64,
}

/// One routed outgoing datagram paired with the local route that carried it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedDatagram {
    /// Local route id selected for the datagram.
    pub route_id: RouteId,
    /// Peer endpoint selected for the datagram.
    pub endpoint: Endpoint,
    /// Complete datagram including the fresh outer route shim.
    pub datagram: Vec<u8>,
}

/// Stream/RPC affinity key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AffinityKey {
    /// BulkPage stream identifier (`Tstream`/`Rstream`).
    Stream(u32),
    /// Independent RPC tag for BulkPage frames without a stream id.
    Rpc(u16),
}

impl AffinityKey {
    /// Derive the affinity key for one BulkPage frame.
    pub fn for_frame(typ: u8, tag: u16, body: &[u8]) -> AffinityKey {
        match typ {
            crate::chan::wire::TSTREAM if body.len() >= 12 => {
                AffinityKey::Stream(u32::from_le_bytes([body[8], body[9], body[10], body[11]]))
            }
            crate::chan::wire::RSTREAM if body.len() >= 4 => {
                AffinityKey::Stream(u32::from_le_bytes([body[0], body[1], body[2], body[3]]))
            }
            _ => AffinityKey::Rpc(tag),
        }
    }

    /// Stable bounded tracker key.
    pub fn key_id(self) -> u64 {
        match self {
            AffinityKey::Stream(stream_id) => u64::from(stream_id),
            AffinityKey::Rpc(tag) => (1u64 << 32) | u64::from(tag),
        }
    }
}

#[derive(Clone, Debug)]
struct RouteRtt {
    estimator: RttEstimator,
    samples: u32,
}

impl RouteRtt {
    fn new() -> RouteRtt {
        RouteRtt { estimator: RttEstimator::new(), samples: 0 }
    }

    fn observe(&mut self, sample_ms: u64) {
        let sample = sample_ms.min(ROUTE_RTT_MAX_SAMPLE_MS);
        self.estimator.observe(sample);
        self.samples = self.samples.saturating_add(1);
    }
}

#[derive(Clone, Debug)]
struct RouteSlot {
    endpoint: Endpoint,
    health: RouteHealth,
    rtt: RouteRtt,
    consecutive_failures: u32,
    counters: RouteCounters,
    last_rx_ms: u64,
    last_tx_ms: u64,
}

impl RouteSlot {
    fn new(endpoint: Endpoint) -> RouteSlot {
        RouteSlot {
            endpoint,
            health: RouteHealth::Healthy,
            rtt: RouteRtt::new(),
            consecutive_failures: 0,
            counters: RouteCounters::default(),
            last_rx_ms: 0,
            last_tx_ms: 0,
        }
    }

    fn info(&self, id: RouteId, route_epoch: u16) -> RouteInfo {
        RouteInfo {
            id,
            endpoint: self.endpoint,
            health: self.health,
            route_epoch,
            rtt_ms: self.rtt.estimator.srtt_ms(),
            rttvar_ms: self.rtt.estimator.rttvar_ms(),
            base_rto_ms: self.rtt.estimator.base_rto_ms(),
            rtt_samples: self.rtt.samples,
            consecutive_failures: self.consecutive_failures,
            counters: self.counters,
            last_rx_ms: self.last_rx_ms,
            last_tx_ms: self.last_tx_ms,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SentFrame {
    affinity: Option<AffinityKey>,
    route_id: RouteId,
    first_tx_ms: u64,
    last_tx_ms: u64,
    transmissions: u32,
}

/// Fixed-capacity authenticated route table with BulkPage affinity scheduling,
/// per-stream one-outstanding tracking, and bounded route health.
#[derive(Clone, Debug)]
pub struct RouteTable {
    local_node: [u8; 16],
    peer_node: [u8; 16],
    routes: [Option<RouteSlot>; MAX_ROUTES],
    route_epoch: u16,
    rr_cursor: RouteId,
    affinity: BTreeMap<AffinityKey, RouteId>,
    affinity_order: VecDeque<AffinityKey>,
    outstanding: StreamOutstanding,
    sent: BTreeMap<u64, SentFrame>,
    failovers: u64,
}

impl RouteTable {
    /// Build a route table seeded with up to `MAX_ROUTES` peer endpoints.
    pub fn new(local_node: [u8; 16], peer_node: [u8; 16], endpoints: &[Endpoint]) -> RouteTable {
        let mut table = RouteTable {
            local_node,
            peer_node,
            routes: [None, None, None, None],
            route_epoch: 0,
            rr_cursor: 0,
            affinity: BTreeMap::new(),
            affinity_order: VecDeque::new(),
            outstanding: StreamOutstanding::new(),
            sent: BTreeMap::new(),
            failovers: 0,
        };
        for endpoint in endpoints.iter().take(MAX_ROUTES) {
            let _ = table.add_route(*endpoint);
        }
        table
    }

    /// The local node id this table validates against.
    pub fn local_node(&self) -> [u8; 16] {
        self.local_node
    }

    /// The authenticated peer node id this table validates against.
    pub fn peer_node(&self) -> [u8; 16] {
        self.peer_node
    }

    /// The number of active routes (at most `MAX_ROUTES`).
    pub fn route_count(&self) -> usize {
        self.routes.iter().filter(|slot| slot.is_some()).count()
    }

    /// Local route/health/failover epoch.
    pub fn route_epoch(&self) -> u16 {
        self.route_epoch
    }

    /// Count of route failovers performed by the scheduler.
    pub fn failover_count(&self) -> u64 {
        self.failovers
    }

    /// Endpoints in route-id order.
    pub fn endpoints(&self) -> Vec<Endpoint> {
        self.routes
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| {
                slot.as_ref().map(|slot| (id as RouteId, slot.endpoint))
            })
            .map(|(_, endpoint)| endpoint)
            .collect()
    }

    /// Snapshots of every active route in route-id order.
    pub fn routes(&self) -> Vec<RouteInfo> {
        self.routes
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| {
                slot.as_ref().map(|slot| slot.info(id as RouteId, self.route_epoch))
            })
            .collect()
    }

    /// One route snapshot.
    pub fn route(&self, id: RouteId) -> Option<RouteInfo> {
        self.slot(id).map(|slot| slot.info(id, self.route_epoch))
    }

    /// One route endpoint.
    pub fn endpoint_of(&self, id: RouteId) -> Option<Endpoint> {
        self.slot(id).map(|slot| slot.endpoint)
    }

    /// Primary route id (the lowest active slot).
    pub fn primary_route(&self) -> Option<RouteId> {
        self.routes
            .iter()
            .enumerate()
            .find_map(|(id, slot)| slot.as_ref().map(|_| id as RouteId))
    }

    /// Primary endpoint (used by Metadata/Control and legacy paths).
    pub fn primary_endpoint(&self) -> Option<Endpoint> {
        self.primary_route().and_then(|id| self.endpoint_of(id))
    }

    fn slot(&self, id: RouteId) -> Option<&RouteSlot> {
        self.routes.get(id as usize).and_then(|slot| slot.as_ref())
    }

    fn slot_mut(&mut self, id: RouteId) -> Option<&mut RouteSlot> {
        self.routes.get_mut(id as usize).and_then(|slot| slot.as_mut())
    }

    fn bump_route_epoch(&mut self) {
        self.route_epoch = self.route_epoch.wrapping_add(1);
    }

    fn insert_slot(&mut self, endpoint: Endpoint) -> Option<RouteId> {
        let free = self.routes.iter().position(|slot| slot.is_none())?;
        let id = free as RouteId;
        self.routes[free] = Some(RouteSlot::new(endpoint));
        self.bump_route_epoch();
        Some(id)
    }

    /// Add a configured/control-plane peer endpoint (capacity `MAX_ROUTES`).
    /// Data-plane endpoint admission still requires authenticated receive.
    pub fn add_route(&mut self, endpoint: Endpoint) -> Option<RouteId> {
        if let Some(id) = self.route_id_for(endpoint) {
            return Some(id);
        }
        self.insert_slot(endpoint)
    }

    /// The route id currently bound to `endpoint`, if any.
    pub fn route_id_for(&self, endpoint: Endpoint) -> Option<RouteId> {
        self.routes.iter().enumerate().find_map(|(id, slot)| {
            let slot = slot.as_ref()?;
            (slot.endpoint == endpoint).then_some(id as RouteId)
        })
    }

    /// Admit or refresh `endpoint` after full inner-packet authentication.
    ///
    /// A new endpoint takes a free slot; when full, a Failed slot may be
    /// rebound.  Healthy/degraded slots are never displaced by an
    /// unauthenticated hint.  Returns the route id when tracked.
    pub fn admit_authenticated(&mut self, endpoint: Endpoint, now: u64) -> Option<RouteId> {
        if let Some(id) = self.route_id_for(endpoint) {
            if let Some(slot) = self.slot_mut(id) {
                slot.counters.received = slot.counters.received.saturating_add(1);
                slot.last_rx_ms = now;
                slot.consecutive_failures = 0;
                if slot.health != RouteHealth::Healthy {
                    slot.health = RouteHealth::Healthy;
                    self.bump_route_epoch();
                }
            }
            return Some(id);
        }
        if let Some(id) = self.insert_slot(endpoint) {
            if let Some(slot) = self.slot_mut(id) {
                slot.counters.received = 1;
                slot.last_rx_ms = now;
            }
            return Some(id);
        }
        let failed = self.routes.iter().position(|slot| {
            slot.as_ref().is_some_and(|slot| slot.health == RouteHealth::Failed)
        })?;
        let id = failed as RouteId;
        let mut fresh = RouteSlot::new(endpoint);
        fresh.counters.received = 1;
        fresh.last_rx_ms = now;
        self.routes[failed] = Some(fresh);
        self.affinity.retain(|_, route| *route != id);
        self.affinity_order.retain(|key| self.affinity.contains_key(key));
        self.bump_route_epoch();
        Some(id)
    }

    /// Record an authenticated receive on an already-known route.
    pub fn note_rx(&mut self, id: RouteId, now: u64) {
        if let Some(slot) = self.slot_mut(id) {
            slot.counters.received = slot.counters.received.saturating_add(1);
            slot.last_rx_ms = now;
            slot.consecutive_failures = 0;
            if slot.health != RouteHealth::Healthy {
                slot.health = RouteHealth::Healthy;
                self.bump_route_epoch();
            }
        }
    }

    fn note_tx(&mut self, id: RouteId, now: u64, retransmit: bool) {
        if let Some(slot) = self.slot_mut(id) {
            slot.counters.sent = slot.counters.sent.saturating_add(1);
            if retransmit {
                slot.counters.retransmits = slot.counters.retransmits.saturating_add(1);
            }
            slot.last_tx_ms = now;
        }
    }

    /// Record one bounded RTT sample for `id`.
    pub fn observe_rtt(&mut self, id: RouteId, sample_ms: u64) {
        if let Some(slot) = self.slot_mut(id) {
            slot.rtt.observe(sample_ms);
        }
    }

    /// Record one payload or timeout failure and apply degradation/failure
    /// thresholds.  Returns the resulting health.
    pub fn note_route_failure(
        &mut self,
        id: RouteId,
        kind: RouteFailureKind,
        _now: u64,
    ) -> RouteHealth {
        let Some(slot) = self.slot_mut(id) else {
            return RouteHealth::Failed;
        };
        slot.consecutive_failures = slot
            .consecutive_failures
            .saturating_add(1)
            .min(ROUTE_MAX_CONSECUTIVE_FAILURES);
        match kind {
            RouteFailureKind::Payload => {
                slot.counters.payload_failures =
                    slot.counters.payload_failures.saturating_add(1);
            }
            RouteFailureKind::Timeout => {
                slot.counters.timeout_failures =
                    slot.counters.timeout_failures.saturating_add(1);
            }
        }
        let next = if slot.consecutive_failures >= ROUTE_FAIL_FAILURES {
            RouteHealth::Failed
        } else if slot.consecutive_failures >= ROUTE_DEGRADE_FAILURES {
            RouteHealth::Degraded
        } else {
            slot.health
        };
        let previous = slot.health;
        if next != previous {
            slot.health = next;
            match next {
                RouteHealth::Degraded => {
                    slot.counters.degraded_transitions =
                        slot.counters.degraded_transitions.saturating_add(1);
                }
                RouteHealth::Failed => {
                    slot.counters.failed_transitions =
                        slot.counters.failed_transitions.saturating_add(1);
                }
                RouteHealth::Healthy => {}
            }
            self.bump_route_epoch();
        }
        next
    }

    /// Record a Stage-2 payload failure for a known endpoint (never admits a
    /// new endpoint).
    pub fn note_payload_failure_at(
        &mut self,
        endpoint: Endpoint,
        now: u64,
    ) -> Option<RouteId> {
        let id = self.route_id_for(endpoint)?;
        let _ = self.note_route_failure(id, RouteFailureKind::Payload, now);
        Some(id)
    }

    /// Explicitly mark a route healthy (keepalive/recovery).
    pub fn mark_healthy(&mut self, id: RouteId) -> bool {
        let Some(slot) = self.slot_mut(id) else {
            return false;
        };
        slot.consecutive_failures = 0;
        if slot.health == RouteHealth::Healthy {
            return false;
        }
        slot.health = RouteHealth::Healthy;
        self.bump_route_epoch();
        true
    }

    /// Explicitly mark a route degraded.
    pub fn mark_degraded(&mut self, id: RouteId) -> bool {
        let Some(slot) = self.slot_mut(id) else {
            return false;
        };
        if slot.health == RouteHealth::Degraded {
            return false;
        }
        slot.health = RouteHealth::Degraded;
        slot.counters.degraded_transitions =
            slot.counters.degraded_transitions.saturating_add(1);
        self.bump_route_epoch();
        true
    }

    /// Explicitly mark a route failed.
    pub fn mark_failed(&mut self, id: RouteId) -> bool {
        let Some(slot) = self.slot_mut(id) else {
            return false;
        };
        if slot.health == RouteHealth::Failed {
            return false;
        }
        slot.health = RouteHealth::Failed;
        slot.counters.failed_transitions =
            slot.counters.failed_transitions.saturating_add(1);
        self.bump_route_epoch();
        true
    }

    fn pick_rr(&mut self, wanted: RouteHealth, exclude: Option<RouteId>) -> Option<RouteId> {
        let count = MAX_ROUTES;
        let start = self.rr_cursor as usize % count;
        for step in 0..count {
            let idx = (start + step) % count;
            let Some(slot) = self.routes[idx].as_ref() else { continue };
            let id = idx as RouteId;
            if exclude == Some(id) || slot.health != wanted {
                continue;
            }
            self.rr_cursor = ((idx + 1) % count) as RouteId;
            return Some(id);
        }
        None
    }

    /// Select a route for `key` (or the primary route for `None`).
    ///
    /// Existing affinity keeps its healthy route; a new key acquires the
    /// next healthy route round-robin.  A degraded/failed affinity fails over
    /// to a healthy alternate and records the new affinity.
    pub fn select_route(&mut self, key: Option<AffinityKey>, _now: u64) -> Option<RouteId> {
        let Some(key) = key else {
            return self.primary_route();
        };
        if let Some(&current) = self.affinity.get(&key) {
            if let Some(slot) = self.slot(current) {
                if slot.health == RouteHealth::Healthy {
                    return Some(current);
                }
            }
            if self.slot(current).is_some() {
                if let Some(alternate) = self.pick_rr(RouteHealth::Healthy, Some(current)) {
                    self.affinity.insert(key, alternate);
                    self.failovers = self.failovers.saturating_add(1);
                    self.bump_route_epoch();
                    return Some(alternate);
                }
                if self
                    .slot(current)
                    .is_some_and(|slot| slot.health == RouteHealth::Degraded)
                {
                    return Some(current);
                }
                return None;
            }
            self.affinity.remove(&key);
            self.affinity_order.retain(|entry| *entry != key);
        }
        let chosen = self
            .pick_rr(RouteHealth::Healthy, None)
            .or_else(|| self.pick_rr(RouteHealth::Degraded, None))?;
        if self.affinity.len() >= ROUTE_AFFINITY_MAX {
            if let Some(oldest) = self.affinity_order.pop_front() {
                self.affinity.remove(&oldest);
            }
        }
        self.affinity.insert(key, chosen);
        self.affinity_order.push_back(key);
        Some(chosen)
    }

    /// Current route affinity without scheduling.
    pub fn affinity_route(&self, key: AffinityKey) -> Option<RouteId> {
        self.affinity.get(&key).copied()
    }

    /// Release one affinity (e.g. stream FIN).
    pub fn release_affinity(&mut self, key: AffinityKey) {
        self.affinity.remove(&key);
        self.affinity_order.retain(|entry| *entry != key);
    }

    /// Retire sent-frame records whose sequence is no longer retained by the
    /// session; samples bounded per-route RTT for first transmissions.
    pub fn reconcile_retired(&mut self, retained: &[u64], now: u64) -> usize {
        let retired: Vec<u64> = self
            .sent
            .keys()
            .filter(|seq| !retained.contains(seq))
            .copied()
            .collect();
        for seq in &retired {
            if let Some(frame) = self.sent.remove(seq) {
                let _ = self.outstanding.retire_seq(*seq);
                if frame.transmissions == 1 {
                    let sample = now.saturating_sub(frame.first_tx_ms);
                    if let Some(slot) = self.slot_mut(frame.route_id) {
                        slot.rtt.observe(sample);
                    }
                }
            }
        }
        retired.len()
    }

    /// Remove dead sent records without a retained view (used when all state
    /// has been cleared by a rekey).
    pub fn reconcile_empty(&mut self) -> usize {
        let retired = self.sent.len();
        self.sent.clear();
        self.outstanding.clear();
        retired
    }

    /// Check one-outstanding-per-key and select a route before sealing.
    pub fn prepare_send(
        &mut self,
        key: AffinityKey,
        retained: &[u64],
        now: u64,
    ) -> core::result::Result<RouteId, RouteSealError> {
        self.reconcile_retired(retained, now);
        if self.outstanding.is_busy(key.key_id()) {
            return Err(RouteSealError::StreamBusy);
        }
        if !self.affinity.contains_key(&key) && self.outstanding.len() >= ROUTE_AFFINITY_MAX {
            return Err(RouteSealError::StreamBusy);
        }
        self.select_route(Some(key), now).ok_or(RouteSealError::NoHealthyRoute)
    }

    /// Record one newly sealed BulkPage frame against its stream/RPC.
    pub fn record_sealed(
        &mut self,
        key: AffinityKey,
        seq: u64,
        route_id: RouteId,
        now: u64,
    ) {
        let _ = self.outstanding.admit(key.key_id(), seq);
        self.sent.insert(
            seq,
            SentFrame {
                affinity: Some(key),
                route_id,
                first_tx_ms: now,
                last_tx_ms: now,
                transmissions: 1,
            },
        );
        self.note_tx(route_id, now, false);
    }

    /// The outstanding sequence for an affinity key.
    pub fn outstanding_for(&self, key: AffinityKey) -> Option<u64> {
        self.outstanding.outstanding(key.key_id())
    }

    /// The number of stream/RPC keys with an outstanding frame.
    pub fn outstanding_len(&self) -> usize {
        self.outstanding.len()
    }

    /// The route recorded for a sent sequence (used by tests and diagnostics).
    pub fn sent_route(&self, seq: u64) -> Option<RouteId> {
        self.sent.get(&seq).map(|frame| frame.route_id)
    }

    /// Update a retransmission's route after a timeout or NACK.
    ///
    /// A timeout records a route health failure first; a degraded/failed
    /// route rebinds the retained exact inner packet to a healthy alternate
    /// and bumps the local `route_epoch` (never `path_epoch_le`).
    pub fn retransmit_route(
        &mut self,
        seq: u64,
        timeout: bool,
        retained: &[u64],
        now: u64,
    ) -> Option<RouteId> {
        if !retained.contains(&seq) {
            return None;
        }
        let (current, affinity) = match self.sent.get(&seq) {
            Some(frame) => (frame.route_id, frame.affinity),
            None => return None,
        };
        if timeout {
            let _ = self.note_route_failure(current, RouteFailureKind::Timeout, now);
        }
        let current_health = self.slot(current).map(|slot| slot.health)?;
        let selected = if current_health == RouteHealth::Healthy {
            current
        } else {
            self.pick_rr(RouteHealth::Healthy, Some(current))
                .or_else(|| {
                    (current_health == RouteHealth::Degraded).then_some(current)
                })?
        };
        if let Some(frame) = self.sent.get_mut(&seq) {
            frame.route_id = selected;
            frame.last_tx_ms = now;
            frame.transmissions = frame.transmissions.saturating_add(1);
        }
        if let Some(key) = affinity {
            self.affinity.insert(key, selected);
        }
        if selected != current {
            self.failovers = self.failovers.saturating_add(1);
            self.bump_route_epoch();
        }
        self.note_tx(selected, now, true);
        Some(selected)
    }

    /// Wrap an inner sealed packet with a fresh outer route shim for `id`.
    pub fn wrap(
        &self,
        route_id: RouteId,
        lane: MeshLane,
        path_epoch: u16,
        inner: &[u8],
    ) -> Option<Vec<u8>> {
        self.slot(route_id)?;
        Some(wrap_route_header(
            self.local_node,
            self.peer_node,
            path_epoch,
            lane,
            inner,
        ))
    }

    /// Validate one outer route header against this table's node identities.
    pub fn validate_header(&self, datagram: &[u8]) -> core::result::Result<MeshRouteHeader, MeshRouteError> {
        validate_route_header(self.local_node, self.peer_node, datagram)
    }
}

fn header_of_inner(inner: &[u8]) -> Option<Header> {
    let bytes: &[u8; HEADER_LEN] = inner.get(..HEADER_LEN)?.try_into().ok()?;
    Some(Header::decode(bytes))
}

/// Wrap one sealed inner packet with a fresh 40-byte outer route shim.
pub fn wrap_route_header(
    local_node: [u8; 16],
    peer_node: [u8; 16],
    path_epoch: u16,
    lane: MeshLane,
    inner: &[u8],
) -> Vec<u8> {
    let route = MeshRouteHeader {
        dst_node: peer_node,
        src_node: local_node,
        payload_len_le: (inner.len() as u32).to_le_bytes(),
        path_epoch_le: path_epoch.to_le_bytes(),
        lane: lane as u8,
        hop_limit: 64,
    };
    let mut datagram = Vec::with_capacity(MESH_ROUTE_HDR_LEN + inner.len());
    datagram.extend_from_slice(&route.to_bytes());
    datagram.extend_from_slice(inner);
    datagram
}

/// Validate the untrusted outer route shim and return its decoded header
/// (the payload is not yet authenticated).
pub fn validate_route_header(
    local_node: [u8; 16],
    peer_node: [u8; 16],
    datagram: &[u8],
) -> core::result::Result<MeshRouteHeader, MeshRouteError> {
    if datagram.len() < MESH_ROUTE_HDR_LEN {
        return Err(MeshRouteError::Route("mesh_route: truncated datagram"));
    }
    let route = MeshRouteHeader::from_bytes(datagram).map_err(MeshRouteError::Route)?;
    if route.dst_node != local_node {
        return Err(MeshRouteError::Route("mesh_route: not this node's datagram"));
    }
    if route.src_node != peer_node {
        return Err(MeshRouteError::Route("mesh_route: not this peer's datagram"));
    }
    let payload_len = u32::from_le_bytes(route.payload_len_le) as usize;
    if MESH_ROUTE_HDR_LEN.checked_add(payload_len) != Some(datagram.len()) {
        return Err(MeshRouteError::Route(
            "mesh_route: route length disagrees with the datagram",
        ));
    }
    Ok(route)
}

fn seal_error(error: SealError) -> RouteSealError {
    match error {
        SealError::Closed => RouteSealError::Closed,
        SealError::Backpressure => RouteSealError::Backpressure,
    }
}

fn seal_error_message(error: RouteSealError) -> &'static str {
    match error {
        RouteSealError::Closed => "mesh_route: session is closed",
        RouteSealError::Backpressure => "mesh_route: retained window is full",
        RouteSealError::StreamBusy => "mesh_route: stream has an unacknowledged frame",
        RouteSealError::NoHealthyRoute => "mesh_route: no healthy route",
    }
}

/// One authenticated overlay peer with a fixed four-route table.
pub struct MeshPeer {
    routes: RouteTable,
    session: Session,
    msize: u32,
    last_reject: Option<IngressReject>,
}

impl MeshPeer {
    /// Build a peer around an established session and its initial endpoint.
    pub fn new(
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoint: Endpoint,
        session: Session,
    ) -> MeshPeer {
        MeshPeer::with_routes(local_node, peer_node, &[endpoint], session)
    }

    /// Build a peer seeded with up to four authenticated peer endpoints.
    pub fn with_routes(
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[Endpoint],
        session: Session,
    ) -> MeshPeer {
        let msize = session.msize();
        let routes = RouteTable::new(local_node, peer_node, endpoints);
        MeshPeer { routes, session, msize, last_reject: None }
    }

    /// The route table (read-only view for diagnostics/affinity queries).
    pub fn route_table(&self) -> &RouteTable {
        &self.routes
    }

    /// The current primary endpoint (route 0 / lowest active slot).
    pub fn endpoint(&self) -> Endpoint {
        self.routes
            .primary_endpoint()
            .unwrap_or(Endpoint::new([0u8; 16], 0))
    }

    /// Number of active routes.
    pub fn route_count(&self) -> usize {
        self.routes.route_count()
    }

    /// Local route/health/failover epoch.
    pub fn route_epoch(&self) -> u16 {
        self.routes.route_epoch()
    }

    /// Snapshots of all active routes.
    pub fn route_infos(&self) -> Vec<RouteInfo> {
        self.routes.routes()
    }

    /// One route snapshot.
    pub fn route_info(&self, id: RouteId) -> Option<RouteInfo> {
        self.routes.route(id)
    }

    /// Add/configure one peer endpoint, bounded by `MAX_ROUTES`.
    pub fn add_route(&mut self, endpoint: Endpoint) -> Option<RouteId> {
        self.routes.add_route(endpoint)
    }

    /// The current outer route `path_epoch`, bound exclusively to the rekey
    /// generation (`Session::generation() as u16`).
    pub fn path_epoch(&self) -> u16 {
        self.session.generation() as u16
    }

    /// Arbitrary local route health mutation: healthy.
    pub fn mark_route_healthy(&mut self, id: RouteId) -> bool {
        self.routes.mark_healthy(id)
    }

    /// Arbitrary local route health mutation: degraded.
    pub fn mark_route_degraded(&mut self, id: RouteId) -> bool {
        self.routes.mark_degraded(id)
    }

    /// Arbitrary local route health mutation: failed.
    pub fn mark_route_failed(&mut self, id: RouteId) -> bool {
        self.routes.mark_failed(id)
    }

    /// Note a timeout failure for `id` and return the resulting health.
    pub fn note_route_timeout(&mut self, id: RouteId, now: u64) -> RouteHealth {
        self.routes.note_route_failure(id, RouteFailureKind::Timeout, now)
    }

    /// Note a payload failure for `id` and return the resulting health.
    pub fn note_route_payload_failure(&mut self, id: RouteId, now: u64) -> RouteHealth {
        self.routes.note_route_failure(id, RouteFailureKind::Payload, now)
    }

    /// Observe a bounded RTT sample for `id`.
    pub fn observe_route_rtt(&mut self, id: RouteId, sample_ms: u64) {
        self.routes.observe_rtt(id, sample_ms);
    }

    /// Current affinity route for a stream/RPC key.
    pub fn affinity_route(&self, key: AffinityKey) -> Option<RouteId> {
        self.routes.affinity_route(key)
    }

    /// The single outstanding sequence for a stream/RPC key.
    pub fn outstanding_for(&self, key: AffinityKey) -> Option<u64> {
        self.routes.outstanding_for(key)
    }

    /// The underlying session (read-only).
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Snapshot authenticated connection telemetry at `now_ms`.
    pub fn telemetry_snapshot(&self, now_ms: u64) -> RateRingSnapshot {
        self.session.telemetry_snapshot(now_ms)
    }

    /// Shared authenticated connection telemetry ring.
    pub fn telemetry_ring(&self) -> Arc<RateAccumulatorRing> {
        self.session.telemetry_ring()
    }

    /// The underlying session (mutable; rekey driving and tests).
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Whether the peer's session has closed.
    pub fn is_closed(&self) -> bool {
        self.session.is_closed()
    }

    /// The most recent inner-packet ingress rejection observed by this peer.
    pub fn last_reject(&self) -> Option<IngressReject> {
        self.last_reject
    }

    /// Open one inbound datagram: validate the untrusted route shim, run the
    /// session's two-stage MAC verification, and only then admit/rebind the
    /// authenticated source endpoint in the route table.
    pub fn receive(&mut self, src: Endpoint, datagram: &mut [u8], now: u64) -> Result<Vec<u8>> {
        self.receive_detailed(src, datagram, now).map_err(|error| match error {
            MeshRouteError::Route(message) => message,
            MeshRouteError::Ingress(_) => "mesh_route: sealed payload failed authentication",
        })
    }

    /// [`Self::receive`] with the structured ingress rejection preserved.
    pub fn receive_detailed(
        &mut self,
        src: Endpoint,
        datagram: &mut [u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, MeshRouteError> {
        self.receive_routed_detailed(src, datagram, now).map(|(_, body)| body)
    }

    /// [`Self::receive_detailed`] returning the route id that carried the
    /// authenticated datagram (`None` only when the four-route table is full
    /// of non-failed routes).
    pub fn receive_routed_detailed(
        &mut self,
        src: Endpoint,
        datagram: &mut [u8],
        now: u64,
    ) -> core::result::Result<(Option<RouteId>, Vec<u8>), MeshRouteError> {
        let route = match validate_route_header(
            self.routes.local_node,
            self.routes.peer_node,
            datagram,
        ) {
            Ok(route) => route,
            Err(error) => {
                self.session.record_security_reject(now);
                return Err(error);
            }
        };
        let lane = match MeshLane::from_u8(route.lane) {
            Some(lane) => lane,
            None => {
                self.session.record_security_reject(now);
                return Err(MeshRouteError::Route("mesh_route: bad lane"));
            }
        };
        let inner = &mut datagram[MESH_ROUTE_HDR_LEN..];
        let sequence = ingress::attempted_sequence(inner, self.msize);
        let packet = match Unverified::new(inner, self.msize) {
            Ok(packet) => packet,
            Err(_) => {
                let reject = ingress_reject(lane, sequence, self.session.recv_generation());
                self.session.record_security_reject(now);
                self.last_reject = Some(reject);
                return Err(MeshRouteError::Ingress(reject));
            }
        };
        let verified = match self.session.open_lane_lossy_detailed(lane, packet, now, true) {
            Ok(verified) => verified,
            Err(reject) => {
                if reject.stage == IngressStage::PayloadMac {
                    let _ = self.routes.note_payload_failure_at(src, now);
                }
                self.last_reject = Some(reject);
                return Err(MeshRouteError::Ingress(reject));
            }
        };
        let body = verified.body().to_vec();
        let route_id = self.routes.admit_authenticated(src, now);
        let retained = self.session.retained_seqs();
        self.routes.reconcile_retired(&retained, now);
        Ok((route_id, body))
    }

    /// Drive P1 reliability timers and wrap every returned exact inner packet
    /// in a fresh outer route shim.  BulkPage retransmissions are rebound to a
    /// healthy alternate route when their route degraded/failed; Metadata
    /// standalone ACKs stay on the primary route.
    pub fn poll_routed_timers(
        &mut self,
        now: u64,
    ) -> core::result::Result<Vec<RoutedDatagram>, Closed> {
        let timers = self.session.poll_timers_detailed(now)?;
        let retained = self.session.retained_seqs();
        let multipath = self.session.features() & FEAT_MULTIPATH != 0;
        let path_epoch = self.path_epoch();
        let mut out = Vec::with_capacity(timers.len());
        for timer in timers {
            let inner = timer.packet;
            match timer.kind {
                TimerPacketKind::StandaloneAck => {
                    let route_id = self.routes.primary_route().ok_or(Closed)?;
                    let datagram = self
                        .routes
                        .wrap(route_id, MeshLane::Metadata, path_epoch, &inner)
                        .ok_or(Closed)?;
                    out.push(RoutedDatagram {
                        route_id,
                        endpoint: self.routes.endpoint_of(route_id).ok_or(Closed)?,
                        datagram,
                    });
                }
                TimerPacketKind::TimeoutRetransmit | TimerPacketKind::NackRetransmit => {
                    let header = header_of_inner(&inner).ok_or(Closed)?;
                    let seq = header.seq;
                    let timeout = timer.kind == TimerPacketKind::TimeoutRetransmit;
                    let route_id = if multipath {
                        match self.routes.retransmit_route(seq, timeout, &retained, now) {
                            Some(route_id) => route_id,
                            None => {
                                self.routes.primary_route().ok_or(Closed)?
                            }
                        }
                    } else {
                        self.routes.primary_route().ok_or(Closed)?
                    };
                    let datagram = self
                        .routes
                        .wrap(route_id, MeshLane::BulkPage, path_epoch, &inner)
                        .ok_or(Closed)?;
                    out.push(RoutedDatagram {
                        route_id,
                        endpoint: self.routes.endpoint_of(route_id).ok_or(Closed)?,
                        datagram: datagram,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Drive P1 reliability timers and wrap each returned exact inner packet
    /// in a fresh outer route shim (the outer shim is not retained).
    pub fn poll_timers(&mut self, now: u64) -> core::result::Result<Vec<Vec<u8>>, Closed> {
        Ok(self
            .poll_routed_timers(now)?
            .into_iter()
            .map(|routed| routed.datagram)
            .collect())
    }

    /// Route-aware seal.  BulkPage frames with `FEAT_MULTIPATH` use
    /// per-stream/RPC affinity and the one-outstanding rule; Metadata/Control
    /// frames stay on the primary route with unchanged behavior.
    #[allow(clippy::too_many_arguments)]
    pub fn try_seal_lane(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, RouteSealError> {
        if self.session.is_closed() {
            return Err(RouteSealError::Closed);
        }
        let multipath = self.session.features() & FEAT_MULTIPATH != 0
            && lane == MeshLane::BulkPage;
        if multipath {
            let key = AffinityKey::for_frame(typ, tag, body);
            let retained = self.session.retained_seqs();
            let route_id = self.routes.prepare_send(key, &retained, now)?;
            let inner = self
                .session
                .try_seal_lane(lane, typ, tag, fid_handle, exts, body, now)
                .map_err(seal_error)?;
            let header = header_of_inner(&inner).ok_or(RouteSealError::Closed)?;
            self.routes.record_sealed(key, header.seq, route_id, now);
            let path_epoch = self.path_epoch();
            self.routes
                .wrap(route_id, lane, path_epoch, &inner)
                .ok_or(RouteSealError::NoHealthyRoute)
        } else {
            let route_id = self.routes.primary_route().ok_or(RouteSealError::NoHealthyRoute)?;
            let inner = self
                .session
                .try_seal_lane(lane, typ, tag, fid_handle, exts, body, now)
                .map_err(seal_error)?;
            let path_epoch = self.path_epoch();
            self.routes
                .wrap(route_id, lane, path_epoch, &inner)
                .ok_or(RouteSealError::NoHealthyRoute)
        }
    }

    /// Seal one outgoing message and prepend the route shim.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> Result<Vec<u8>> {
        self.try_seal_lane(lane, typ, tag, fid_handle, exts, body, now)
            .map_err(seal_error_message)
    }
}

fn ingress_reject(lane: MeshLane, sequence: Option<u64>, generation: u32) -> IngressReject {
    let reject = IngressReject::new(IngressStage::FrameSize, generation, lane);
    match sequence {
        Some(sequence) => reject.with_sequence(sequence),
        None => reject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chan::transport::{Handshake, Role, TransportConfig};
    use crate::chan::wire;
    use crate::features::{FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_SACK_NACK};
    use crypto::key::Key;

    fn pair() -> (Session, Session) {
        let mut config = TransportConfig::datagram(8192);
        config.features = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH;
        let mut client = Handshake::new(Role::Client, config);
        let mut server = Handshake::new(Role::Server, config);
        for (i, typ) in [wire::TVERSION, wire::RVERSION, wire::TAUTH, wire::RAUTH]
            .into_iter()
            .enumerate()
        {
            let mut frame = [0u8; 7];
            frame[4] = typ;
            frame[5..7].copy_from_slice(&(i as u16).to_le_bytes());
            client.absorb_plain(&frame);
            server.absorb_plain(&frame);
        }
        let key = Key::from_bytes([0x5a; 32]);
        (client.finish(key.clone()), server.finish(key))
    }

    fn endpoint(last: u8, port: u16) -> Endpoint {
        let mut addr = [0u8; 16];
        addr[10] = 0xff;
        addr[11] = 0xff;
        addr[12] = 10;
        addr[13] = 0;
        addr[14] = 0;
        addr[15] = last;
        Endpoint::new(addr, port)
    }

    #[test]
    fn only_two_stage_authenticated_source_change_admits_a_route() {
        let (client_session, server_session) = pair();
        let client_node = [0x11; 16];
        let server_node = [0x22; 16];
        let mut client = MeshPeer::new(client_node, server_node, endpoint(1, 9999), client_session);
        let mut server = MeshPeer::new(server_node, client_node, endpoint(2, 564), server_session);
        assert_eq!(server.route_count(), 1);
        assert_eq!(server.path_epoch(), 0, "initial path_epoch is rekey generation 0");

        let mut first = client
            .seal(MeshLane::Control, wire::TVERSION, 1, [0; 8], &Exts::default(), b"one", 0)
            .expect("seal");
        assert_eq!(server.receive(endpoint(1, 9999), &mut first, 0).expect("open"), b"one");
        assert_eq!(server.route_count(), 2, "authenticated source admits a second route");
        let route_epoch = server.route_epoch();
        assert_eq!(server.path_epoch(), 0, "endpoint admission never bumps path_epoch");
        assert!(server.route_info(1).is_some());
        assert_eq!(server.endpoint(), endpoint(2, 564), "primary route stays route 0");

        let mut second = client
            .seal(MeshLane::Control, wire::TVERSION, 2, [0; 8], &Exts::default(), b"two", 0)
            .expect("seal");
        assert_eq!(server.receive(endpoint(3, 9999), &mut second, 0).expect("open"), b"two");
        assert_eq!(server.route_count(), 3);
        assert!(server.route_epoch() > route_epoch);
        assert_eq!(server.path_epoch(), 0);

        let mut forged = client
            .seal(MeshLane::Control, wire::TVERSION, 3, [0; 8], &Exts::default(), b"forged", 0)
            .expect("seal");
        forged[40 + 8] ^= 0x80;
        assert!(server.receive(endpoint(4, 9999), &mut forged, 0).is_err());
        assert_eq!(server.route_count(), 3, "a failed header MAC never admits an endpoint");
        assert_eq!(server.path_epoch(), 0);

        let mut payload_forged = client
            .seal(MeshLane::Control, wire::TVERSION, 4, [0; 8], &Exts::default(), b"payload", 0)
            .expect("seal");
        let last = payload_forged.len() - 1;
        payload_forged[last] ^= 0x80;
        assert!(server.receive(endpoint(5, 9999), &mut payload_forged, 0).is_err());
        assert_eq!(server.route_count(), 3, "a failed payload MAC never admits an endpoint");
        assert_eq!(server.path_epoch(), 0);
    }

    #[test]
    fn receive_detailed_replay_drops_without_moving_the_endpoint() {
        let (client_session, server_session) = pair();
        let client_node = [0x11; 16];
        let server_node = [0x22; 16];
        let mut client = MeshPeer::new(client_node, server_node, endpoint(1, 9999), client_session);
        let mut server = MeshPeer::new(server_node, client_node, endpoint(2, 564), server_session);

        let sealed = client
            .seal(MeshLane::Control, wire::TVERSION, 1, [0; 8], &Exts::default(), b"one", 0)
            .expect("seal");
        let mut first = sealed.clone();
        assert_eq!(server.receive(endpoint(2, 564), &mut first, 0).expect("open"), b"one");
        let endpoint_before = server.endpoint();
        let epoch_before = server.path_epoch();

        let mut replay = sealed;
        let error = server
            .receive_detailed(endpoint(5, 9999), &mut replay, 0)
            .expect_err("a replayed datagram is dropped");
        let reject = match error {
            MeshRouteError::Ingress(reject) => reject,
            other => panic!("expected an ingress rejection, got {other:?}"),
        };
        assert_eq!(reject.stage, IngressStage::Replay);
        assert_eq_replay(&reject);
        assert_eq!(server.endpoint(), endpoint_before, "a replay never moves the peer");
        assert_eq!(server.path_epoch(), epoch_before);
        assert_eq!(server.route_count(), 1, "a replay never admits a endpoint");
        assert_eq!(server.last_reject(), Some(reject));
        assert!(!server.is_closed(), "a replayed datagram does not tear the session down");
    }

    fn assert_eq_replay(reject: &IngressReject) {
        assert_eq!(reject.sequence, Some(0));
        assert!(reject.duplicate);
        assert!(!reject.payload_mac_failed);
    }

    #[test]
    fn route_table_is_fixed_capacity_and_health_isolated_from_path_epoch() {
        let mut table = RouteTable::new(
            [0x11; 16],
            [0x22; 16],
            &[
                endpoint(1, 1),
                endpoint(2, 2),
                endpoint(3, 3),
                endpoint(4, 4),
            ],
        );
        assert_eq!(table.route_count(), MAX_ROUTES);
        assert_eq!(table.add_route(endpoint(5, 5)), None, "capacity is at most four routes");
        assert_eq!(table.failover_count(), 0);
        assert_eq!(table.note_route_failure(0, RouteFailureKind::Timeout, 100), RouteHealth::Degraded);
        assert_eq!(table.route(0).unwrap().counters.timeout_failures, 1);
        assert_eq!(table.note_route_failure(0, RouteFailureKind::Timeout, 101), RouteHealth::Degraded);
        assert_eq!(table.note_route_failure(0, RouteFailureKind::Payload, 102), RouteHealth::Failed);
        assert_eq!(table.route(0).unwrap().counters.failed_transitions, 1);
        let ep = table.endpoint_of(0).unwrap();
        let _ = table.note_payload_failure_at(ep, 103);
        assert_eq!(table.route(0).unwrap().counters.payload_failures, 2);
        assert_eq!(table.route_epoch(), 6);
    }

    #[test]
    fn route_selection_round_robins_new_keys_and_respects_affinity() {
        let mut table = RouteTable::new(
            [0x11; 16],
            [0x22; 16],
            &[endpoint(1, 1), endpoint(2, 2)],
        );
        let a = AffinityKey::Stream(1);
        let b = AffinityKey::Stream(2);
        let c = AffinityKey::Stream(3);
        let ra = table.select_route(Some(a), 0).unwrap();
        let rb = table.select_route(Some(b), 0).unwrap();
        assert_ne!(ra, rb);
        assert_eq!(table.select_route(Some(a), 0), Some(ra), "stream keeps affinity");
        let rc = table.select_route(Some(c), 0).unwrap();
        assert_eq!(rc, ra, "new streams round-robin healthy routes");
        let _ = table.mark_failed(ra);
        assert_eq!(table.select_route(Some(a), 1), Some(rb), "failed affinity fails over");
        assert_eq_degraded_rtt(&mut table, rb);
    }

    fn assert_eq_degraded_rtt(table: &mut RouteTable, id: RouteId) {
        table.observe_rtt(id, u64::MAX);
        let info = table.route(id).unwrap();
        assert!(info.rtt_ms.unwrap() <= ROUTE_RTT_MAX_SAMPLE_MS);
        assert_eq!(info.rtt_samples, 1);
    }
}
