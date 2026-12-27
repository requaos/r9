//! union — accelerated union-mount resolution: per-layer Roaring skip
//! filters, speculative parallel probes, a 32-byte route cache and
//! `MNT_MESH_SOFT` partition isolation (DIST-06; RFC §8, AC-P04).
//!
//! A layer's `entry_hashes` filter is a skip hint: a static layer whose
//! filter does not contain the salted `(parent_qid, name)` hash is never
//! probed, while a dynamic layer (`/proc`, `/net`, …) is always probed.  The
//! caller supplies the parallel dispatcher through [`UnionProbe`], which
//! returns answers in completion order.  The highest-priority answer wins;
//! among equal priorities the earliest completion wins (D-11).  The winner
//! is committed to a 32-byte [`UnionRouteEntry`] in a quotiented
//! `FlattenedTphtShard<4>` (four words) with a 4-bit use clock for aging.
//!
//! A soft mount that times out is marked degraded and bypassed until
//! [`UnionTable::mark_healthy`]; an isolated soft mount returns
//! [`UnionError::TimedOut`] immediately instead of parking the caller.
//!
//! `#[forbid(unsafe_code)]`: the route shard is the safe `TphtStore` seam.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use ds::rate_ring::RateRingSnapshot;
use ds::roaring::RoaringBitmap;
use ds::tpht::flattened::FlattenedTphtShard;
use ds::tpht::store::TphtStore;
use ds::tpht::NoProbe;

use crate::dat::Qid;
use crate::mesh_route::RouteHealth;
use crate::mcslock::{Lock, LockNode};
use crate::ras::{RasEvent, RasEventKind, RasSeverity};
use crate::smp::LockRank;

/// The pinned 32-byte route entry.
pub const UNION_ROUTE_LEN: usize = 32;
/// Minimum effective bandwidth in the route cost model.
pub const ROUTE_SCORE_MIN_BPS: u64 = 131_072;
/// Cold-link optimistic RTT prior in microseconds.
pub const ROUTE_SCORE_COLD_SRTT_US: u64 = 1_000;
/// Per-recent-authenticated-drop penalty in microseconds.
pub const ROUTE_SCORE_DROP_PENALTY_US: u64 = 25_000;
/// Fixed penalty while RBAC shaping is active (no exact Q8 in a ring snapshot).
pub const ROUTE_SCORE_SHAPING_PENALTY_US: u64 = 100_000;
/// Deferred degraded-route cost so healthy routes win while it stays eligible.
pub const ROUTE_SCORE_DEGRADED_US: u64 = u64::MAX / 4;
/// Normalized snapshot flag bits used by the cost estimator.
pub const ROUTE_SCORE_FLAG_DEGRADED: u32 = 0x0010;
pub const ROUTE_SCORE_FLAG_SHAPING: u32 = 0x0080;

/// Expected request completion cost in microseconds: lower is better.
///
/// Combines propagation RTT, queueing jitter (`2 * rttvar`), queue drain from
/// observed throughput and inflight bytes, recent authenticated drops (the
/// 960 ms rate-ring window, so old loss decays out), and shaping/degraded
/// flags. Explicit union priorities and checkpoint selection are unaffected:
/// callers compare scores only within the same explicit priority group.
pub fn score_connection_cost_us(
    snap: &RateRingSnapshot,
    expected_transfer_bytes: u64,
    nominal_floor_bps: u64,
) -> u64 {
    if snap.flags & ROUTE_SCORE_FLAG_DEGRADED != 0 {
        return ROUTE_SCORE_DEGRADED_US;
    }
    let rtt_base_us = if snap.srtt_us == 0 {
        ROUTE_SCORE_COLD_SRTT_US
    } else {
        u64::from(snap.srtt_us).saturating_add(u64::from(snap.rttvar_us).saturating_mul(2))
    };
    let effective_bps = snap
        .rx_bytes_per_sec
        .max(snap.tx_bytes_per_sec)
        .max(nominal_floor_bps)
        .max(ROUTE_SCORE_MIN_BPS);
    let queued = expected_transfer_bytes.saturating_add(u64::from(snap.inflight_bytes));
    let drain_us = u64::try_from(
        u128::from(queued).saturating_mul(1_000_000) / u128::from(effective_bps),
    )
    .unwrap_or(u64::MAX);
    let drop_penalty_us = u64::from(snap.recent_auth_drops)
        .saturating_mul(ROUTE_SCORE_DROP_PENALTY_US);
    let shaping_penalty_us = if snap.flags & ROUTE_SCORE_FLAG_SHAPING != 0 {
        ROUTE_SCORE_SHAPING_PENALTY_US
    } else {
        0
    };
    rtt_base_us
        .saturating_add(drain_us)
        .saturating_add(drop_penalty_us)
        .saturating_add(shaping_penalty_us)
}
/// The soft-mount mount flag (`MNT_MESH_SOFT`, RFC §8).
pub const MNT_MESH_SOFT: u32 = 0x0020;

const ROUTE_SOFT: u8 = 0x01;
const ROUTE_DYNAMIC: u8 = 0x02;

/// Domain label for rank-private checkpoint layer selection (spec §8).
pub const CHECKPOINT_LAYER_DOMAIN: &[u8] = b"r9 9p2000.aead checkpoint layer v1";

/// The largest layer_count accepted by the rank-private sharding config
/// (union route entries carry a one-byte layer index).
pub const MAX_CHECKPOINT_LAYERS: u32 = 256;

/// Rank-private checkpoint mount configuration: `(run_id, rank, layer_count)`.
///
/// This is sharding metadata only: it selects one rank-private target layer
/// and never claims shared-file reconstruction (P6B requires a separate
/// byte-range manifest specification).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckpointMountConfig {
    pub run_id: u64,
    pub rank: u32,
    pub layer_count: u32,
}

impl CheckpointMountConfig {
    /// Construct and validate a checkpoint mount config.
    pub fn new(run_id: u64, rank: u32, layer_count: u32) -> Result<CheckpointMountConfig, UnionError> {
        let config = CheckpointMountConfig { run_id, rank, layer_count };
        config.validate().map(|()| config)
    }

    /// Refuse zero/oversized layer_count and rank >= layer_count.
    pub fn validate(&self) -> Result<(), UnionError> {
        if self.layer_count == 0
            || self.layer_count > MAX_CHECKPOINT_LAYERS
            || self.rank >= self.layer_count
        {
            return Err(UnionError::InvalidCheckpoint);
        }
        Ok(())
    }

    /// The selected layer index in `0..layer_count`, domain-separated BLAKE3.
    pub fn selected_layer(&self) -> Result<usize, UnionError> {
        checkpoint_layer_index(self.run_id, self.rank, self.layer_count)
    }

    /// Parsed checkpoint mount options; empty options mean legacy mode.
    pub fn parse(options: &[u8]) -> Result<Option<CheckpointMountConfig>, UnionError> {
        parse_checkpoint_mount_options(options)
    }

    /// Include run_id and rank in the physical segment name so independent
    /// rank layers never rely on same-name file merging.
    pub fn segment_name(&self, logical: &[u8]) -> Result<Vec<u8>, UnionError> {
        checkpoint_segment_name(self, logical)
    }
}

/// Select the rank-private layer index using BLAKE3 over an explicit domain
/// label and fixed-width little-endian `(run_id, rank, layer_count)` values.
pub fn checkpoint_layer_index(
    run_id: u64,
    rank: u32,
    layer_count: u32,
) -> Result<usize, UnionError> {
    let config = CheckpointMountConfig { run_id, rank, layer_count };
    config.validate()?;
    let mut input = Vec::with_capacity(CHECKPOINT_LAYER_DOMAIN.len() + 1 + 16);
    input.extend_from_slice(CHECKPOINT_LAYER_DOMAIN);
    input.push(0);
    input.extend_from_slice(&run_id.to_le_bytes());
    input.extend_from_slice(&rank.to_le_bytes());
    input.extend_from_slice(&layer_count.to_le_bytes());
    let digest = crypto::mac::blake3_hash(&input);
    let value = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    Ok((value % layer_count as u64) as usize)
}

/// Validate that the mount declares exactly `target_count` rank-private
/// target layers and return the selected target index.
pub fn select_checkpoint_target(
    config: &CheckpointMountConfig,
    target_count: usize,
) -> Result<usize, UnionError> {
    config.validate()?;
    if target_count == 0 || config.layer_count as usize != target_count {
        return Err(UnionError::InvalidCheckpoint);
    }
    config.selected_layer()
}

/// Build the run/rank-qualified segment name for a rank-private checkpoint
/// file.  The logical name must be one safe 9P name component.
pub fn checkpoint_segment_name(
    config: &CheckpointMountConfig,
    logical: &[u8],
) -> Result<Vec<u8>, UnionError> {
    config.validate()?;
    if logical.is_empty() || logical.contains(&b'/') || logical.contains(&0) {
        return Err(UnionError::InvalidCheckpoint);
    }
    let prefix = format!("run-{}-rank-{}-", config.run_id, config.rank);
    let mut name = Vec::with_capacity(prefix.len() + logical.len());
    name.extend_from_slice(prefix.as_bytes());
    name.extend_from_slice(logical);
    Ok(name)
}

/// Parse checkpoint mount options.  Empty (or whitespace-only) input means a
/// legacy mount (`Ok(None)`).  Accepted words: optional `checkpoint` marker,
/// then `run=<u64>`/`run_id=<u64>`, `rank=<u32>`, `layers=<u32>`/`layer_count=<u32>`.
pub fn parse_checkpoint_mount_options(
    options: &[u8],
) -> Result<Option<CheckpointMountConfig>, UnionError> {
    let text = core::str::from_utf8(options).map_err(|_| UnionError::InvalidCheckpoint)?;
    let mut saw_word = false;
    let mut run_id = None;
    let mut rank = None;
    let mut layer_count = None;
    for word in text.split_whitespace() {
        if !saw_word && word == "checkpoint" {
            saw_word = true;
            continue;
        }
        saw_word = true;
        let (key, value) = word.split_once('=').ok_or(UnionError::InvalidCheckpoint)?;
        if value.is_empty() {
            return Err(UnionError::InvalidCheckpoint);
        }
        match key {
            "run" | "run_id" => {
                if run_id.is_some() {
                    return Err(UnionError::InvalidCheckpoint);
                }
                run_id = Some(value.parse::<u64>().map_err(|_| UnionError::InvalidCheckpoint)?);
            }
            "rank" => {
                if rank.is_some() {
                    return Err(UnionError::InvalidCheckpoint);
                }
                rank = Some(value.parse::<u32>().map_err(|_| UnionError::InvalidCheckpoint)?);
            }
            "layers" | "layer_count" => {
                if layer_count.is_some() {
                    return Err(UnionError::InvalidCheckpoint);
                }
                layer_count =
                    Some(value.parse::<u32>().map_err(|_| UnionError::InvalidCheckpoint)?);
            }
            _ => return Err(UnionError::InvalidCheckpoint),
        }
    }
    if !saw_word {
        return Ok(None);
    }
    let (Some(run_id), Some(rank), Some(layer_count)) = (run_id, rank, layer_count) else {
        return Err(UnionError::InvalidCheckpoint);
    };
    CheckpointMountConfig::new(run_id, rank, layer_count).map(Some)
}

/// Deterministic placeholder local node identity for union RAS events.
pub const UNION_RAS_SOURCE_NODE_ID: [u8; 16] = *b"r9.union.node\0\0\0";
static UNION_RAS_SEQ: AtomicU64 = AtomicU64::new(1);

/// The stable affected resource id of a union layer (its name hash).
pub fn layer_ras_id(name: &[u8]) -> u32 {
    entry_hash(0, name)
}

/// Pure union-degradation transition tracker (deterministic for tests).
pub struct UnionRasTracker {
    source_node_id: [u8; 16],
    next_seq: u64,
}

impl UnionRasTracker {
    /// Build a tracker starting at `next_seq`.
    pub const fn new(source_node_id: [u8; 16], next_seq: u64) -> UnionRasTracker {
        UnionRasTracker { source_node_id, next_seq }
    }

    /// Record a degradation transition; repeats emit nothing.
    pub fn note_degraded(&mut self, affected_id: u32, transitioned: bool) -> Option<RasEvent> {
        if !transitioned {
            return None;
        }
        let event = RasEvent {
            event_kind: RasEventKind::LinkDegraded,
            severity: RasSeverity::Warning,
            affected_id,
            source_node_id: self.source_node_id,
            event_seq: self.next_seq,
            timestamp_ns: 0,
            eta_ns: u64::MAX,
            pid: u32::MAX,
            proc_gen: 0,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        Some(event)
    }
}

/// The salted entry hash `(parent_qid_lo as u32) ^ name_hash`.
pub fn entry_hash(parent_qid: u64, name: &[u8]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for &byte in name {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash ^ parent_qid as u32
}

/// One 32-byte cached route: the qid, the layer's generation, the 4-bit
/// use clock and the layer/priority/type bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnionRouteEntry {
    pub qid_path: u64,
    pub lease_gen: u64,
    pub qid_vers: u32,
    pub last_used: u8,
    pub qid_type: u8,
    pub layer: u8,
    pub priority: u8,
    pub flags: u8,
    pub _reserved: [u8; 3],
    pub hash: u32,
}

const _: () = assert!(core::mem::size_of::<UnionRouteEntry>() == UNION_ROUTE_LEN);

impl UnionRouteEntry {
    /// The qid this route names.
    pub fn qid(&self) -> Qid {
        Qid { path: self.qid_path, vers: self.qid_vers, typ: self.qid_type }
    }

    /// Whether the winning layer was a soft mount.
    pub fn is_soft(&self) -> bool {
        self.flags & ROUTE_SOFT != 0
    }

    /// Whether the winning layer was a dynamic device layer.
    pub fn is_dynamic(&self) -> bool {
        self.flags & ROUTE_DYNAMIC != 0
    }

    fn to_words(&self) -> [u64; 4] {
        [
            self.qid_path,
            self.lease_gen,
            self.qid_vers as u64 | (self.last_used as u64) << 32 | (self.qid_type as u64) << 40,
            self.layer as u64
                | (self.priority as u64) << 8
                | (self.flags as u64) << 16
                | (self.hash as u64) << 32,
        ]
    }

    fn from_words(words: &[u64; 4]) -> UnionRouteEntry {
        UnionRouteEntry {
            qid_path: words[0],
            lease_gen: words[1],
            qid_vers: words[2] as u32,
            last_used: (words[2] >> 32) as u8,
            qid_type: (words[2] >> 40) as u8,
            layer: words[3] as u8,
            priority: (words[3] >> 8) as u8,
            flags: (words[3] >> 16) as u8,
            _reserved: [0; 3],
            hash: (words[3] >> 32) as u32,
        }
    }
}

/// One union layer: its priority, skip filter, dynamic/soft flags and
/// health.
pub struct UnionLayer {
    name: Vec<u8>,
    priority: u8,
    dynamic: bool,
    soft_mount: bool,
    published: bool,
    entry_hashes: RoaringBitmap,
    degraded: AtomicBool,
    generation: AtomicU32,
}

impl UnionLayer {
    /// A layer with no published filter (every name matches until
    /// [`Self::publish`] is called).
    pub fn new(name: &[u8], priority: u8, dynamic: bool, soft_mount: bool) -> UnionLayer {
        UnionLayer {
            name: name.to_vec(),
            priority,
            dynamic,
            soft_mount,
            published: false,
            entry_hashes: RoaringBitmap::new(),
            degraded: AtomicBool::new(false),
            generation: AtomicU32::new(1),
        }
    }

    /// Publish one `(parent, name)` hash into the skip filter.
    pub fn publish(&mut self, parent_qid: u64, name: &[u8]) {
        self.entry_hashes.insert(entry_hash(parent_qid, name));
        self.published = true;
    }

    /// Drop the filter (every name matches again).
    pub fn unpublish(&mut self) {
        self.entry_hashes = RoaringBitmap::new();
        self.published = false;
    }

    /// Whether this layer may hold `(parent, name)`.  A dynamic layer and
    /// an unpublished filter always match; the walk's result is the truth.
    pub fn matches(&self, parent_qid: u64, name: &[u8]) -> bool {
        if self.dynamic || !self.published {
            return true;
        }
        self.entry_hashes.contains(entry_hash(parent_qid, name))
    }

    /// The layer's name (diagnostics).
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// The priority (higher wins).
    pub fn priority(&self) -> u8 {
        self.priority
    }

    /// Whether this is a dynamic device layer.
    pub fn is_dynamic(&self) -> bool {
        self.dynamic
    }

    /// Whether this layer was mounted with `MNT_MESH_SOFT`.
    pub fn is_soft(&self) -> bool {
        self.soft_mount
    }

    /// Whether the layer is currently bypassed.
    pub fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::Acquire)
    }

    /// Mark the peer degraded (a probe exceeded its budget), publishing one
    /// `LinkDegraded` RAS event on the healthy-to-degraded transition only.
    pub fn mark_degraded(&self) {
        if self.degraded.swap(true, Ordering::AcqRel) {
            return;
        }
        let seq = UNION_RAS_SEQ.fetch_add(1, Ordering::AcqRel);
        let mut tracker = UnionRasTracker::new(UNION_RAS_SOURCE_NODE_ID, seq);
        if let Some(event) = tracker.note_degraded(layer_ras_id(&self.name), true) {
            let _ = crate::ras::publish_local_event(event);
        }
    }

    /// Keepalive recovery: probe the layer again.
    pub fn mark_healthy(&self) {
        self.degraded.store(false, Ordering::Release);
    }

    /// The route generation (bumped on invalidation).
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    /// Invalidate cached routes from this layer.
    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Apply multipath route health to this soft-mount layer: a degraded or
    /// failed route bypasses the layer and invalidates cached routes, while
    /// healthy recovery re-enables it.
    pub fn apply_route_health(&self, health: RouteHealth) -> bool {
        match health {
            RouteHealth::Healthy => {
                let was_degraded = self.is_degraded();
                self.mark_healthy();
                if was_degraded {
                    self.invalidate();
                }
                was_degraded
            }
            RouteHealth::Degraded | RouteHealth::Failed => {
                let was_degraded = self.is_degraded();
                self.mark_degraded();
                self.invalidate();
                !was_degraded
            }
        }
    }

    /// The route-health view used by the soft-mount bypass.
    pub fn route_health(&self) -> RouteHealth {
        if self.is_degraded() { RouteHealth::Degraded } else { RouteHealth::Healthy }
    }
}

/// Why a union resolution failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnionError {
    /// No layer matched and no soft peer timed out.
    NoMatch,
    /// A soft peer exceeded its budget; the route is bypassed or isolated.
    TimedOut,
    /// The route table could not store the winner.
    NoMemory,
    /// Invalid checkpoint mount configuration or segment name.
    InvalidCheckpoint,
    /// The selected checkpoint layer is degraded; never relocate output.
    DegradedSelectedLayer,
}

/// One layer's answer, in the order the dispatcher completed it.
#[derive(Clone, Copy, Debug)]
pub struct ProbeAnswer {
    /// The layer index the answer belongs to.
    pub layer: usize,
    /// The walked qid, or the layer's failure.
    pub result: Result<Qid, UnionError>,
}

/// The parallel-dispatch seam: walk every named layer and return the
/// answers in completion order.  The kernel implementation fans the probes
/// out to workers; host pins use threads or a scripted order.
pub trait UnionProbe {
    /// Probe `layers` for `name`; `deadline_ms` is the `EXT_DEADLINE`
    /// budget (0 = none).
    fn probe(&mut self, name: &[u8], layers: &[usize], deadline_ms: u64) -> Vec<ProbeAnswer>;
}

/// A chain's coordinator, erased over the TPHT store so `pgrp` can hold the
/// arch's frame-backed table (or a test's boxed one) without naming it.
pub trait UnionResolver: Send + Sync {
    /// Resolve `(parent, name)` to the winning layer's route.
    fn resolve_route(
        &self,
        parent_qid: u64,
        name: &[u8],
        probe: &mut dyn UnionProbe,
    ) -> Result<UnionRouteEntry, UnionError> {
        self.resolve_route_with_deadline(parent_qid, name, probe, 0)
    }

    /// Resolve `(parent, name)` under a per-probe `deadline_ms`.
    fn resolve_route_with_deadline(
        &self,
        parent_qid: u64,
        name: &[u8],
        probe: &mut dyn UnionProbe,
        deadline_ms: u64,
    ) -> Result<UnionRouteEntry, UnionError>;

    /// Mark `layer` degraded and invalidate its cached routes, so a stale
    /// route pointing at a silent soft peer misses on the next walk.
    fn mark_degraded_and_invalidate(&self, layer: usize);

    /// Whether the layer is currently marked degraded (checkpoint active
    /// layer selection must fail closed rather than fail over).
    fn is_layer_degraded(&self, _layer: usize) -> bool {
        false
    }

    /// Clear a soft-mount degradation mark (keepalive recovery).
    fn mark_layer_healthy(&self, _layer: usize) {}
}

impl<S: TphtStore<4>> UnionResolver for UnionTable<S> {
    fn resolve_route_with_deadline(
        &self,
        parent_qid: u64,
        name: &[u8],
        probe: &mut dyn UnionProbe,
        deadline_ms: u64,
    ) -> Result<UnionRouteEntry, UnionError> {
        UnionTable::resolve_route_with_deadline(self, parent_qid, name, probe, deadline_ms)
    }

    fn mark_degraded_and_invalidate(&self, layer: usize) {
        UnionTable::mark_degraded_and_invalidate(self, layer);
    }

    fn is_layer_degraded(&self, layer: usize) -> bool {
        UnionTable::is_degraded(self, layer)
    }

    fn mark_layer_healthy(&self, layer: usize) {
        UnionTable::mark_healthy(self, layer);
    }
}

struct Routes<S: TphtStore<4>> {
    shard: FlattenedTphtShard<4, NoProbe, S>,
    keys: BTreeMap<u64, u8>,
    clock: u8,
}

/// The union coordinator: layers, filters and the route cache.
pub struct UnionTable<S: TphtStore<4>> {
    layers: Vec<UnionLayer>,
    routes: Lock<Routes<S>>,
}

impl<S: TphtStore<4>> UnionTable<S> {
    /// Build a table for `layers` with `blocks` route-cache home blocks.
    pub fn new(layers: Vec<UnionLayer>, blocks: usize) -> Result<UnionTable<S>, UnionError> {
        let shard = FlattenedTphtShard::<4, NoProbe, S>::new(blocks)
            .map_err(|_| UnionError::NoMemory)?;
        Ok(UnionTable {
            layers,
            routes: Lock::new_ranked(
                "union-routes",
                LockRank::DevMid,
                Routes { shard, keys: BTreeMap::new(), clock: 0 },
            ),
        })
    }

    /// The layer count.
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// The layer at `index`.
    pub fn layer(&self, index: usize) -> Option<&UnionLayer> {
        self.layers.get(index)
    }

    /// Whether the layer is degraded.
    pub fn is_degraded(&self, index: usize) -> bool {
        self.layers.get(index).is_some_and(UnionLayer::is_degraded)
    }

    /// Keepalive recovery for a layer.
    pub fn mark_healthy(&self, index: usize) {
        if let Some(layer) = self.layers.get(index) {
            layer.mark_healthy();
        }
    }

    /// Invalidate the layer's cached routes.
    pub fn invalidate(&self, index: usize) {
        if let Some(layer) = self.layers.get(index) {
            layer.invalidate();
        }
    }

    /// Degrade a silent soft layer and invalidate its routes in one step
    /// (the cached-route failover's recovery).
    pub fn mark_degraded_and_invalidate(&self, index: usize) {
        if let Some(layer) = self.layers.get(index) {
            layer.mark_degraded();
            layer.invalidate();
        }
    }

    /// Integrate a multipath route health transition for one union layer
    /// with the existing soft-mount bypass/deadline behavior.  Returns true
    /// when the bypass state changed.
    pub fn apply_route_health(&self, index: usize, health: RouteHealth) -> bool {
        self.layers.get(index).is_some_and(|layer| layer.apply_route_health(health))
    }

    /// The soft-mount route-health view for one layer.
    pub fn layer_route_health(&self, index: usize) -> Option<RouteHealth> {
        self.layers.get(index).map(UnionLayer::route_health)
    }

    /// Whether `(parent, name)` currently has a valid cached route.
    pub fn cached(&self, parent_qid: u64, name: &[u8]) -> bool {
        let key = route_key(parent_qid, name);
        let node = LockNode::new();
        let routes = self.routes.lock(&node);
        let hash = entry_hash(parent_qid, name);
        self.valid_route(&routes, key, hash).is_some()
    }

    /// Advance the 4-bit use clock and evict routes older than `max_age`.
    /// Returns how many routes left the cache.
    pub fn advance_clock(&self, max_age: u8) -> usize {
        let node = LockNode::new();
        let mut routes = self.routes.lock(&node);
        routes.clock = routes.clock.wrapping_add(1) & 0x0F;
        let clock = routes.clock;
        let stale: Vec<u64> = routes
            .keys
            .iter()
            .filter(|(_, used)| clock.wrapping_sub(**used) & 0x0F > max_age)
            .map(|(key, _)| *key)
            .collect();
        for key in &stale {
            let _ = routes.shard.remove(*key, |_| true);
            routes.keys.remove(key);
        }
        stale.len()
    }

    /// Resolve `(parent, name)`: a valid cached route is returned without a
    /// probe; otherwise the matching layers are probed and the highest
    /// priority's earliest answer is committed.
    pub fn resolve(
        &self,
        parent_qid: u64,
        name: &[u8],
        probe: &mut dyn UnionProbe,
        deadline_ms: u64,
    ) -> Result<Qid, UnionError> {
        self.resolve_route_with_deadline(parent_qid, name, probe, deadline_ms)
            .map(|entry| entry.qid())
    }

    /// Resolve `(parent, name)` to the winning layer's route entry, so a
    /// caller that holds the per-layer chans can return the exact member the
    /// coordinator chose.
    pub fn resolve_route(
        &self,
        parent_qid: u64,
        name: &[u8],
        probe: &mut dyn UnionProbe,
        deadline_ms: u64,
    ) -> Result<UnionRouteEntry, UnionError> {
        self.resolve_route_with_deadline(parent_qid, name, probe, deadline_ms)
    }

    /// As [`Self::resolve_route`], named for the per-probe deadline it carries.
    pub fn resolve_route_with_deadline(
        &self,
        parent_qid: u64,
        name: &[u8],
        probe: &mut dyn UnionProbe,
        deadline_ms: u64,
    ) -> Result<UnionRouteEntry, UnionError> {
        let key = route_key(parent_qid, name);
        {
            let node = LockNode::new();
            let mut routes = self.routes.lock(&node);
            let hash = entry_hash(parent_qid, name);
            if let Some(entry) = self.valid_route(&routes, key, hash) {
                let mut entry = entry;
                entry.last_used = routes.clock;
                Self::commit(&mut routes, key, entry);
                return Ok(entry);
            }
        }

        let mut matching = Vec::new();
        let mut degraded_soft = false;
        for (index, layer) in self.layers.iter().enumerate() {
            if layer.is_soft() && layer.is_degraded() {
                degraded_soft = true;
                continue;
            }
            if layer.matches(parent_qid, name) {
                matching.push(index);
            }
        }
        if matching.is_empty() {
            return if degraded_soft { Err(UnionError::TimedOut) } else { Err(UnionError::NoMatch) };
        }

        let answers = probe.probe(name, &matching, deadline_ms);
        let mut best: Option<UnionRouteEntry> = None;
        let mut timed_out = false;
        for answer in answers {
            let Some(layer) = self.layers.get(answer.layer) else { continue };
            if !matching.contains(&answer.layer) {
                continue;
            }
            match answer.result {
                Ok(qid) => {
                    let replace = best.as_ref().is_none_or(|entry| layer.priority() > entry.priority);
                    if replace {
                        let mut entry = UnionRouteEntry {
                            qid_path: qid.path,
                            lease_gen: layer.generation() as u64,
                            qid_vers: qid.vers,
                            last_used: 0,
                            qid_type: qid.typ,
                            layer: answer.layer as u8,
                            priority: layer.priority(),
                            flags: (if layer.is_soft() { ROUTE_SOFT } else { 0 })
                                | (if layer.is_dynamic() { ROUTE_DYNAMIC } else { 0 }),
                            _reserved: [0; 3],
                            hash: entry_hash(parent_qid, name),
                        };
                        let node = LockNode::new();
                        let routes = self.routes.lock(&node);
                        entry.last_used = routes.clock;
                        best = Some(entry);
                    }
                }
                Err(UnionError::TimedOut) => {
                    if layer.is_soft() {
                        layer.mark_degraded();
                        timed_out = true;
                    }
                }
                Err(_) => {}
            }
        }
        let Some(entry) = best else {
            return if timed_out || degraded_soft {
                Err(UnionError::TimedOut)
            } else {
                Err(UnionError::NoMatch)
            };
        };
        {
            let node = LockNode::new();
            let mut routes = self.routes.lock(&node);
            Self::commit(&mut routes, key, entry);
        }
        Ok(entry)
    }

    fn valid_route(&self, routes: &Routes<S>, key: u64, hash: u32) -> Option<UnionRouteEntry> {
        let entry = routes
            .shard
            .lookup(key, |value| ((value[3] >> 32) as u32) == hash)
            .map(|found| UnionRouteEntry::from_words(&found.value))?;
        if entry.hash != hash {
            return None;
        }
        let layer = self.layers.get(entry.layer as usize)?;
        if entry.lease_gen != layer.generation() as u64 {
            return None;
        }
        if layer.is_soft() && layer.is_degraded() {
            return None;
        }
        Some(entry)
    }

    fn commit(routes: &mut Routes<S>, key: u64, entry: UnionRouteEntry) {
        let _ = routes.shard.remove(key, |_| true);
        if routes.shard.insert(key, entry.to_words(), |_| true).is_ok() {
            routes.keys.insert(key, entry.last_used);
        }
    }
}

fn route_key(parent_qid: u64, name: &[u8]) -> u64 {
    parent_qid
        .wrapping_mul(0x0000_0100_0000_01b3)
        ^ entry_hash(parent_qid, name) as u64
}
