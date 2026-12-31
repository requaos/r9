#![forbid(unsafe_code)]

//! Deterministic graph fixture model, retained layout, and bounded monochrome
//! coverage rasterizer/atlas oracle.

use std::collections::{BTreeMap, BTreeSet};

use r9_draw::{Point, Rectangle};

pub type NodeId = u32;

pub const EDGE_FLAG_SOFT_MOUNT: u32 = 0x0001;
pub const EDGE_FLAG_DEGRADED: u32 = 0x0002;
pub const EDGE_FLAG_REKEYING: u32 = 0x0004;
pub const EDGE_FLAG_RELAY_HOP: u32 = 0x0008;
pub const EDGE_FLAG_RBAC_SHAPING: u32 = 0x0010;

pub const MAX_FLATTEN_SEGMENTS: usize = 64;
pub const MAX_TILE_DIM: u16 = 64;
pub const MAX_TILES_PER_GRAPH: usize = 256;
pub const MAX_SEGMENTS_PER_GRAPH: usize = 4096;
pub const ATLAS_MAX_BYTES: usize = 1024 * 1024;
pub const SUBSAMPLES_PER_AXIS: u32 = 4;
pub const FX_SCALE: i32 = 256;
pub const FLATTEN_TOLERANCE_QUARTER_PX: i32 = 64;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct EdgeKey {
    pub reporter_node_id: NodeId,
    pub conv_id: u32,
    pub endpoints: (NodeId, NodeId),
}

impl EdgeKey {
    pub fn new(reporter_node_id: NodeId, conv_id: u32, a: NodeId, b: NodeId) -> Self {
        let endpoints = if a <= b { (a, b) } else { (b, a) };
        Self { reporter_node_id, conv_id, endpoints }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ReconstructionProvenance {
    Synchronized,
    ColdAnchored,
    UnknownDrops,
    Stale,
    ConservativeAnchor,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NodeData {
    pub label: String,
    pub is_local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeSample {
    pub reporter_node_id: NodeId,
    pub conv_id: u32,
    pub endpoints: (NodeId, NodeId),
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub inflight_bytes: u32,
    pub drop_count: u32,
    pub prev_drop_count: Option<u32>,
    pub policy_seq: u64,
    pub feedback_scale_q8: u8,
    pub flags: u32,
    pub stale: bool,
    pub provenance_override: Option<ReconstructionProvenance>,
}

impl EdgeSample {
    pub fn fixture(
        reporter_node_id: NodeId,
        conv_id: u32,
        a: NodeId,
        b: NodeId,
    ) -> Self {
        let endpoints = if a <= b { (a, b) } else { (b, a) };
        Self {
            reporter_node_id,
            conv_id,
            endpoints,
            srtt_us: 400,
            rttvar_us: 20,
            min_rtt_us: 390,
            rx_bps: 10_000_000,
            tx_bps: 10_000_000,
            inflight_bytes: 2048,
            drop_count: 0,
            prev_drop_count: Some(0),
            policy_seq: 1,
            feedback_scale_q8: 255,
            flags: 0,
            stale: false,
            provenance_override: None,
        }
    }

    pub fn key(&self) -> EdgeKey {
        let (a, b) = self.endpoints;
        EdgeKey::new(self.reporter_node_id, self.conv_id, a, b)
    }

    pub fn is_degraded(&self) -> bool {
        self.flags & EDGE_FLAG_DEGRADED != 0
    }

    pub fn shaping_active(&self) -> bool {
        self.flags & EDGE_FLAG_RBAC_SHAPING != 0 || self.feedback_scale_q8 < 255
    }

    pub fn halo_active(&self) -> bool {
        self.shaping_active() && !self.is_degraded()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GraphModel {
    pub local_node: Option<NodeId>,
    pub nodes: BTreeMap<NodeId, NodeData>,
    pub edges: BTreeMap<EdgeKey, EdgeSample>,
}

impl GraphModel {
    pub fn new(local_node: Option<NodeId>) -> Self {
        let mut graph = Self { local_node, nodes: BTreeMap::new(), edges: BTreeMap::new() };
        if let Some(id) = local_node {
            graph.add_node(id, format!("node-{id}"));
        }
        graph
    }

    pub fn add_node(&mut self, id: NodeId, label: impl Into<String>) {
        let is_local = self.local_node == Some(id);
        self.nodes.insert(id, NodeData { label: label.into(), is_local });
    }

    pub fn upsert_node(&mut self, id: NodeId, label: impl Into<String>) {
        self.add_node(id, label);
    }

    pub fn set_local_node(&mut self, id: Option<NodeId>) {
        self.local_node = id;
        for (node_id, node) in self.nodes.iter_mut() {
            node.is_local = Some(*node_id) == id;
        }
        if let Some(id) = id {
            if !self.nodes.contains_key(&id) {
                self.add_node(id, format!("node-{id}"));
            }
        }
    }

    pub fn node(&self, id: NodeId) -> Option<&NodeData> {
        self.nodes.get(&id)
    }

    pub fn insert_edge(&mut self, sample: EdgeSample) -> EdgeKey {
        let key = sample.key();
        let (a, b) = key.endpoints;
        for endpoint in [a, b] {
            if !self.nodes.contains_key(&endpoint) && self.local_node != Some(endpoint) {
                self.add_node(endpoint, format!("node-{endpoint}"));
            }
        }
        self.edges.insert(key, sample);
        key
    }

    pub fn remove_edge(&mut self, key: &EdgeKey) -> bool {
        self.edges.remove(key).is_some()
    }

    pub fn remove_node(&mut self, id: NodeId) -> bool {
        let had_node = self.nodes.remove(&id).is_some();
        let before = self.edges.len();
        self.edges.retain(|key, _| key.endpoints.0 != id && key.endpoints.1 != id);
        let removed_edges = before - self.edges.len();
        if self.local_node == Some(id) {
            self.local_node = None;
        }
        had_node || removed_edges > 0
    }

    pub fn remove_reporter(&mut self, reporter: NodeId) -> usize {
        let before = self.edges.len();
        self.edges.retain(|key, _| key.reporter_node_id != reporter);
        before - self.edges.len()
    }

    pub fn replace_reporter_table(
        &mut self,
        reporter: NodeId,
        samples: impl IntoIterator<Item = EdgeSample>,
    ) -> usize {
        let removed = self.remove_reporter(reporter);
        for mut sample in samples {
            sample.reporter_node_id = reporter;
            let key = sample.key();
            let (a, b) = key.endpoints;
            for endpoint in [a, b] {
                if !self.nodes.contains_key(&endpoint) && self.local_node != Some(endpoint) {
                    self.add_node(endpoint, format!("node-{endpoint}"));
                }
            }
            self.edges.insert(key, sample);
        }
        removed
    }

    pub fn clear(&mut self) {
        self.local_node = None;
        self.nodes.clear();
        self.edges.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.node_ids().is_empty() && self.edges.is_empty()
    }

    pub fn edge(&self, key: &EdgeKey) -> Option<&EdgeSample> {
        self.edges.get(key)
    }

    pub fn edge_mut(&mut self, key: &EdgeKey) -> Option<&mut EdgeSample> {
        self.edges.get_mut(key)
    }

    pub fn node_ids(&self) -> Vec<NodeId> {
        let mut ids: BTreeSet<NodeId> = self.nodes.keys().copied().collect();
        if let Some(local) = self.local_node {
            ids.insert(local);
        }
        for key in self.edges.keys() {
            ids.insert(key.endpoints.0);
            ids.insert(key.endpoints.1);
        }
        ids.into_iter().collect()
    }

    pub fn is_local(&self, id: NodeId) -> bool {
        self.local_node == Some(id) || self.nodes.get(&id).is_some_and(|node| node.is_local)
    }

    pub fn label(&self, id: NodeId) -> String {
        self.nodes.get(&id).map_or_else(|| format!("node-{id}"), |node| node.label.clone())
    }
}

const NORM_SCALE: i32 = 10_000;
const RING_DIRS: [(i32, i32); 16] = [
    (10_000, 0),
    (9_239, 3_827),
    (7_071, 7_071),
    (3_827, 9_239),
    (0, 10_000),
    (-3_827, 9_239),
    (-7_071, 7_071),
    (-9_239, 3_827),
    (-10_000, 0),
    (-9_239, -3_827),
    (-7_071, -7_071),
    (-3_827, -9_239),
    (0, -10_000),
    (3_827, -9_239),
    (7_071, -7_071),
    (9_239, -3_827),
];

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct NodeCoord {
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub pinned: bool,
}

impl NodeCoord {
    pub const CENTER: Self = Self { x: 5_000, y: 5_000, vx: 0, vy: 0, pinned: true };
}

fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

pub fn isqrt_u64(n: u64) -> u64 {
    if n == 0 {
        return 0;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros() + 1) / 2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct LayoutSyncStats {
    pub added: usize,
    pub removed: usize,
    pub retained: usize,
}

#[derive(Clone, Debug, Default)]
pub struct GraphLayout {
    pub coords: BTreeMap<NodeId, NodeCoord>,
    pub steps: u64,
}

impl GraphLayout {
    pub fn new() -> Self {
        Self::default()
    }

    fn seed_coord(&self, graph: &GraphModel, id: NodeId, ids: &[NodeId]) -> NodeCoord {
        if graph.is_local(id) {
            return NodeCoord::CENTER;
        }
        let idx = ids.iter().position(|candidate| *candidate == id).unwrap_or(0);
        let dir = RING_DIRS[idx % RING_DIRS.len()];
        let radius = 3_100 + ((idx % 3) as i32) * 220;
        let x = clamp_i32(5_000 + dir.0 * radius / NORM_SCALE, 800, 9_200);
        let y = clamp_i32(5_000 + dir.1 * radius / NORM_SCALE, 1_000, 9_000);
        NodeCoord { x, y, vx: 0, vy: 0, pinned: false }
    }

    pub fn sync(&mut self, graph: &GraphModel) -> LayoutSyncStats {
        let ids = graph.node_ids();
        let current: BTreeSet<NodeId> = ids.iter().copied().collect();
        let before = self.coords.len();
        self.coords.retain(|id, _| current.contains(id));
        let removed = before - self.coords.len();
        let mut added = 0;
        for id in &ids {
            if !self.coords.contains_key(id) {
                let coord = self.seed_coord(graph, *id, &ids);
                self.coords.insert(*id, coord);
                added += 1;
            }
            if let Some(coord) = self.coords.get_mut(id) {
                coord.pinned = graph.is_local(*id);
                if coord.pinned {
                    *coord = NodeCoord::CENTER;
                }
            }
        }
        LayoutSyncStats { added, removed, retained: self.coords.len() }
    }

    pub fn step(&mut self, graph: &GraphModel) {
        let ids: Vec<NodeId> = self.coords.keys().copied().collect();
        if ids.len() <= 1 {
            return;
        }
        let mut forces: BTreeMap<NodeId, (i64, i64)> =
            ids.iter().map(|id| (*id, (0i64, 0i64))).collect();

        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                let Some(ci) = self.coords.get(&ids[i]).copied() else { continue };
                let Some(cj) = self.coords.get(&ids[j]).copied() else { continue };
                let dx = i64::from(ci.x - cj.x);
                let dy = i64::from(ci.y - cj.y);
                let dist2 = (dx * dx + dy * dy).max(90_000);
                let dist = isqrt_u64(dist2 as u64).max(1) as i64;
                let f = (2_800_000_000i64 / dist2).min(350);
                let fx = dx * f / dist;
                let fy = dy * f / dist;
                if !ci.pinned {
                    if let Some(force) = forces.get_mut(&ids[i]) {
                        force.0 += fx;
                        force.1 += fy;
                    }
                }
                if !cj.pinned {
                    if let Some(force) = forces.get_mut(&ids[j]) {
                        force.0 -= fx;
                        force.1 -= fy;
                    }
                }
            }
        }

        for key in graph.edges.keys() {
            let (a, b) = key.endpoints;
            let (Some(ca), Some(cb)) =
                (self.coords.get(&a).copied(), self.coords.get(&b).copied())
            else {
                continue;
            };
            let srtt_us = graph.edges.get(key).map_or(0, |sample| sample.srtt_us);
            let dx = i64::from(cb.x - ca.x);
            let dy = i64::from(cb.y - ca.y);
            let dist = isqrt_u64((dx * dx + dy * dy) as u64).max(1) as i64;
            let target_len = match srtt_us {
                0..=500 => 2_200,
                501..=2_000 => 2_500,
                2_001..=10_000 => 2_900,
                _ => 3_400,
            };
            let f = (dist - target_len) * 8 / 100;
            let fx = dx * f / dist;
            let fy = dy * f / dist;
            if !ca.pinned {
                if let Some(force) = forces.get_mut(&a) {
                    force.0 += fx;
                    force.1 += fy;
                }
            }
            if !cb.pinned {
                if let Some(force) = forces.get_mut(&b) {
                    force.0 -= fx;
                    force.1 -= fy;
                }
            }
        }

        for id in ids {
            let Some(coord) = self.coords.get(&id).copied() else { continue };
            if coord.pinned {
                continue;
            }
            let (fx, fy) = forces.get(&id).copied().unwrap_or((0, 0));
            let vx = ((i64::from(coord.vx) + fx) * 72 / 100) as i32;
            let vy = ((i64::from(coord.vy) + fy) * 72 / 100) as i32;
            let x = clamp_i32(coord.x + vx, 800, 9_200);
            let y = clamp_i32(coord.y + vy, 1_000, 9_000);
            if let Some(entry) = self.coords.get_mut(&id) {
                entry.vx = vx;
                entry.vy = vy;
                entry.x = x;
                entry.y = y;
            }
        }
        self.steps += 1;
    }

    pub fn settle(&mut self, graph: &GraphModel, steps: u32) {
        for _ in 0..steps {
            self.step(graph);
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Quadratic {
    pub p0: Point,
    pub ctrl: Point,
    pub p1: Point,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EdgeGeometry {
    pub key: EdgeKey,
    pub curve: Quadratic,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutSnapshot {
    pub canvas: Rectangle,
    pub nodes: BTreeMap<NodeId, Point>,
    pub edges: BTreeMap<EdgeKey, EdgeGeometry>,
}

fn map_normalized(coord: NodeCoord, canvas: Rectangle) -> Point {
    let canvas = canvas.canonical();
    let pad_x = 16.min(canvas.dx() / 4);
    let pad_y = 16.min(canvas.dy() / 4);
    let min_x = canvas.min.x + pad_x;
    let max_x = canvas.max.x - pad_x;
    let min_y = canvas.min.y + pad_y;
    let max_y = canvas.max.y - pad_y;
    let inner_dx = (max_x - min_x).max(0);
    let inner_dy = (max_y - min_y).max(0);
    let x = min_x + clamp_i32(coord.x, 0, NORM_SCALE) * inner_dx / NORM_SCALE;
    let y = min_y + clamp_i32(coord.y, 0, NORM_SCALE) * inner_dy / NORM_SCALE;
    Point::new(x, y)
}

fn edge_geometry(key: EdgeKey, p0: Point, p1: Point) -> Quadratic {
    let dx = i64::from(p1.x - p0.x);
    let dy = i64::from(p1.y - p0.y);
    let dist = isqrt_u64((dx * dx + dy * dy) as u64);
    if dist < 2 {
        return Quadratic { p0, ctrl: p0, p1 };
    }
    let base_offset = (dist / 10).clamp(6, 30) as i64;
    let bend = 1 + i64::from(key.conv_id % 3);
    let offset = (base_offset * bend).min(48);
    let sign = if key.conv_id % 2 == 0 { 1 } else { -1 };
    let cx = (i64::from(p0.x) + i64::from(p1.x)) / 2
        + sign * (-dy) * offset / dist as i64;
    let cy =
        (i64::from(p0.y) + i64::from(p1.y)) / 2 + sign * dx * offset / dist as i64;
    Quadratic { p0, ctrl: Point::new(cx as i32, cy as i32), p1 }
}

impl GraphLayout {
    pub fn snapshot(&self, graph: &GraphModel, canvas: Rectangle) -> LayoutSnapshot {
        let canvas = canvas.canonical();
        let node_ids = graph.node_ids();
        let mut nodes = BTreeMap::new();
        for id in node_ids {
            if let Some(coord) = self.coords.get(&id) {
                nodes.insert(id, map_normalized(*coord, canvas));
            }
        }
        let mut edges = BTreeMap::new();
        for key in graph.edges.keys() {
            let (a, b) = key.endpoints;
            let (Some(pa), Some(pb)) = (nodes.get(&a).copied(), nodes.get(&b).copied()) else {
                continue;
            };
            edges.insert(*key, EdgeGeometry { key: *key, curve: edge_geometry(*key, pa, pb) });
        }
        LayoutSnapshot { canvas, nodes, edges }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FxPoint {
    pub x: i32,
    pub y: i32,
}

impl FxPoint {
    pub fn from_px(x: i32, y: i32) -> Self {
        Self { x: x * FX_SCALE, y: y * FX_SCALE }
    }
}

fn midpoint(a: FxPoint, b: FxPoint) -> FxPoint {
    FxPoint { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }
}

fn flatten_recursive(p0: FxPoint, ctrl: FxPoint, p1: FxPoint, depth: u32, out: &mut Vec<FxPoint>) {
    let ax = (p0.x - 2 * ctrl.x + p1.x).abs();
    let ay = (p0.y - 2 * ctrl.y + p1.y).abs();
    let tol = FLATTEN_TOLERANCE_QUARTER_PX;
    if depth >= 6 || ax + ay <= 4 * tol {
        out.push(p1);
        return;
    }
    let m01 = midpoint(p0, ctrl);
    let m12 = midpoint(ctrl, p1);
    let mid = midpoint(m01, m12);
    flatten_recursive(p0, m01, mid, depth + 1, out);
    flatten_recursive(mid, m12, p1, depth + 1, out);
}

/// Deterministic fixed-point quadratic flattening. Returns `p0` followed by at
/// most 64 segment endpoints.
pub fn flatten_quadratic_fx(p0: FxPoint, ctrl: FxPoint, p1: FxPoint) -> Vec<FxPoint> {
    let mut out = Vec::with_capacity(MAX_FLATTEN_SEGMENTS + 1);
    out.push(p0);
    flatten_recursive(p0, ctrl, p1, 0, &mut out);
    out
}

pub fn flatten_quadratic(curve: Quadratic) -> Vec<FxPoint> {
    flatten_quadratic_fx(
        FxPoint::from_px(curve.p0.x, curve.p0.y),
        FxPoint::from_px(curve.ctrl.x, curve.ctrl.y),
        FxPoint::from_px(curve.p1.x, curve.p1.y),
    )
}

fn fnv1a(bytes: &[u8], mut hash: u64) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a(bytes, FNV_OFFSET)
}

pub fn mask_digest(width: u16, height: u16, pixels: &[u8]) -> u64 {
    let mut hash = fnv1a(&width.to_le_bytes(), FNV_OFFSET);
    hash = fnv1a(&height.to_le_bytes(), hash);
    fnv1a(pixels, hash)
}

pub fn staged_row_stride(width: u16) -> usize {
    ((usize::from(width) + 63) / 64) * 64
}

/// The integer the rasteriser counts in: `i64` wherever it can bound every
/// operand ([`capsules_fit_i64`]), `i128` for anything larger, so that no
/// product overflows in either.
trait SampleInt:
    Copy
    + Ord
    + std::ops::Add<Output = Self>
    + std::ops::Sub<Output = Self>
    + std::ops::Mul<Output = Self>
    + std::ops::Div<Output = Self>
    + From<i32>
    + Into<i128>
    + From<u16>
    + From<u32>
{
}

impl SampleInt for i64 {}
impl SampleInt for i128 {}

/// The tile side, the radius and the segment length, in [`FX_SCALE`] units,
/// up to which the rasteriser counts in `i64`.  A sample the loop reaches
/// lies in a segment's box grown by the radius, so its offsets from the
/// segment's ends stay below `2^15`, and `cross * cross`, the largest
/// product of [`segment_hits`], below `2^61`.
const CAPSULE_I64_LIMIT_FX: i32 = MAX_TILE_DIM as i32 * FX_SCALE;

fn segment_hits<T: SampleInt>(px: T, py: T, ax: T, ay: T, bx: T, by: T, r2: T) -> bool {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    if len2 == T::from(0) {
        return wx * wx + wy * wy <= r2;
    }
    let dot = wx * vx + wy * vy;
    if dot <= T::from(0) {
        return wx * wx + wy * wy <= r2;
    }
    if dot >= len2 {
        let dx = px - bx;
        let dy = py - by;
        return dx * dx + dy * dy <= r2;
    }
    let cross = wx * vy - wy * vx;
    cross * cross <= r2 * len2
}

/// Whether a tile's raster has every operand within [`CAPSULE_I64_LIMIT_FX`]:
/// a tile, a radius and segments no longer than that, which is every tile
/// the coverage plan builds.
fn capsules_fit_i64(
    width: u16,
    height: u16,
    segments: &[(FxPoint, FxPoint)],
    radius_fx: i32,
) -> bool {
    width <= MAX_TILE_DIM
        && height <= MAX_TILE_DIM
        && radius_fx <= CAPSULE_I64_LIMIT_FX
        && segments.iter().all(|(a, b)| {
            a.x.saturating_sub(b.x).unsigned_abs() <= CAPSULE_I64_LIMIT_FX as u32
                && a.y.saturating_sub(b.y).unsigned_abs() <= CAPSULE_I64_LIMIT_FX as u32
        })
}

fn rasterize_in<T: SampleInt>(
    tile_min: Point,
    width: u16,
    height: u16,
    segments: &[(FxPoint, FxPoint)],
    radius_fx: i32,
    sample_bits: &mut [u16],
) {
    let w = usize::from(width);
    let scale = T::from(FX_SCALE);
    let origin_x = T::from(tile_min.x) * scale;
    let origin_y = T::from(tile_min.y) * scale;
    let (one, two) = (T::from(1), T::from(2));
    let r = T::from(radius_fx.max(0));
    let r2 = r * r;
    let sub_step = scale / T::from(SUBSAMPLES_PER_AXIS);
    let (max_x, max_y) =
        (i128::from(width) * i128::from(FX_SCALE), i128::from(height) * i128::from(FX_SCALE));
    // A pixel with every sub-sample hit gains nothing from a later segment.
    let every = u16::MAX >> (16 - SUBSAMPLES_PER_AXIS * SUBSAMPLES_PER_AXIS);

    for (a, b) in segments {
        let ax = T::from(a.x) - origin_x;
        let ay = T::from(a.y) - origin_y;
        let bx = T::from(b.x) - origin_x;
        let by = T::from(b.y) - origin_y;
        // The box and the pixel range it reaches are counted as they always
        // were, in `i128`.
        let min_fx_x: i128 = (ax.min(bx) - r).into();
        let max_fx_x: i128 = (ax.max(bx) + r).into();
        let min_fx_y: i128 = (ay.min(by) - r).into();
        let max_fx_y: i128 = (ay.max(by) + r).into();
        if max_fx_x < 0 || max_fx_y < 0 || min_fx_x >= max_x || min_fx_y >= max_y {
            continue;
        }
        let px0 =
            (min_fx_x.div_euclid(i128::from(FX_SCALE))).clamp(0, i128::from(width) - 1) as usize;
        let px1 =
            (max_fx_x.div_euclid(i128::from(FX_SCALE))).clamp(0, i128::from(width) - 1) as usize;
        let py0 =
            (min_fx_y.div_euclid(i128::from(FX_SCALE))).clamp(0, i128::from(height) - 1) as usize;
        let py1 =
            (max_fx_y.div_euclid(i128::from(FX_SCALE))).clamp(0, i128::from(height) - 1) as usize;
        for py in py0..=py1 {
            for px in px0..=px1 {
                let base_x = T::from(px as u32) * scale;
                let base_y = T::from(py as u32) * scale;
                let idx = py * w + px;
                let mut bits = sample_bits[idx];
                if bits == every {
                    continue;
                }
                let mut sy = 0u32;
                while sy < SUBSAMPLES_PER_AXIS {
                    let py_fx = base_y + (T::from(sy) * two + one) * sub_step / two;
                    let mut sx = 0u32;
                    while sx < SUBSAMPLES_PER_AXIS {
                        let bit = 1u16 << (sy * SUBSAMPLES_PER_AXIS + sx);
                        if bits & bit == 0 {
                            let px_fx = base_x + (T::from(sx) * two + one) * sub_step / two;
                            if segment_hits(px_fx, py_fx, ax, ay, bx, by, r2) {
                                bits |= bit;
                            }
                        }
                        sx += 1;
                    }
                    sy += 1;
                }
                sample_bits[idx] = bits;
            }
        }
    }
}

/// Each pixel's coverage: its hit sub-samples out of all, as `0..=255`.
fn coverage_pixels(sample_bits: Vec<u16>) -> Vec<u8> {
    let total_samples = SUBSAMPLES_PER_AXIS * SUBSAMPLES_PER_AXIS;
    let mut pixels = vec![0u8; sample_bits.len()];
    for (idx, bits) in sample_bits.into_iter().enumerate() {
        let hits = bits.count_ones();
        if hits > 0 {
            pixels[idx] = ((hits * 255 + total_samples / 2) / total_samples) as u8;
        }
    }
    pixels
}

pub fn rasterize_capsules(
    tile_min: Point,
    width: u16,
    height: u16,
    segments: &[(FxPoint, FxPoint)],
    radius_fx: i32,
) -> Vec<u8> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let mut sample_bits = vec![0u16; w * h];
    if capsules_fit_i64(width, height, segments, radius_fx) {
        rasterize_in::<i64>(tile_min, width, height, segments, radius_fx, &mut sample_bits);
    } else {
        rasterize_in::<i128>(tile_min, width, height, segments, radius_fx, &mut sample_bits);
    }
    coverage_pixels(sample_bits)
}

#[cfg(test)]
mod raster_tests {
    use super::*;

    /// `count` joined segments whose steps an LCG draws from `-step..=step`.
    fn polyline(count: usize, step: i32, seed: u64) -> Vec<(FxPoint, FxPoint)> {
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(count);
        let (mut x, mut y) = (-3000, -7000);
        for _ in 0..count {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let dx = ((state >> 33) as i32).rem_euclid(2 * step + 1) - step;
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let dy = ((state >> 13) as i32).rem_euclid(2 * step + 1) - step;
            let (nx, ny) = (x + dx, y + dy);
            out.push((FxPoint { x, y }, FxPoint { x: nx, y: ny }));
            (x, y) = (nx, ny);
        }
        out
    }

    /// The definition, with no bounding box and no skipping: every sample
    /// against every segment, counted in `i128`, as each pixel's hit bits.
    fn oracle(
        tile_min: Point,
        width: u16,
        height: u16,
        segments: &[(FxPoint, FxPoint)],
        radius_fx: i32,
    ) -> Vec<u16> {
        let (ox, oy) = (
            i128::from(tile_min.x) * i128::from(FX_SCALE),
            i128::from(tile_min.y) * i128::from(FX_SCALE),
        );
        let (r, sub_step) =
            (i128::from(radius_fx.max(0)), i128::from(FX_SCALE) / i128::from(SUBSAMPLES_PER_AXIS));
        let ends: Vec<_> = segments
            .iter()
            .map(|(a, b)| {
                (
                    i128::from(a.x) - ox,
                    i128::from(a.y) - oy,
                    i128::from(b.x) - ox,
                    i128::from(b.y) - oy,
                )
            })
            .collect();
        let mut out = Vec::with_capacity(usize::from(width) * usize::from(height));
        for py in 0..height {
            for px in 0..width {
                let mut bits = 0u16;
                for sy in 0..SUBSAMPLES_PER_AXIS {
                    for sx in 0..SUBSAMPLES_PER_AXIS {
                        let sample = (
                            i128::from(px) * i128::from(FX_SCALE)
                                + (i128::from(sx) * 2 + 1) * sub_step / 2,
                            i128::from(py) * i128::from(FX_SCALE)
                                + (i128::from(sy) * 2 + 1) * sub_step / 2,
                        );
                        if ends.iter().any(|(ax, ay, bx, by)| {
                            segment_hits(sample.0, sample.1, *ax, *ay, *bx, *by, r * r)
                        }) {
                            bits |= 1u16 << (sy * SUBSAMPLES_PER_AXIS + sx);
                        }
                    }
                }
                out.push(bits);
            }
        }
        out
    }

    fn oracle_coverage(tile_min: Point, segments: &[(FxPoint, FxPoint)], radius: i32) -> Vec<u8> {
        coverage_pixels(oracle(tile_min, MAX_TILE_DIM, MAX_TILE_DIM, segments, radius))
    }

    fn bits(width: u16, height: u16) -> Vec<u16> {
        vec![0u16; usize::from(width) * usize::from(height)]
    }

    #[test]
    fn within_the_limit_both_widths_and_the_oracle_agree() {
        // The limit itself: the largest tile, radius and steps that take the narrow path.
        let limit = CAPSULE_I64_LIMIT_FX;
        let segments = polyline(64, limit, 0x9e3779b9);
        for (width, height) in [(MAX_TILE_DIM, MAX_TILE_DIM), (1, MAX_TILE_DIM), (37, 41)] {
            for radius in [limit, limit / 9 + 1, FX_SCALE] {
                for (x, y) in [(-4096, 7000), (65535, -65535)] {
                    let tile_min = Point { x, y };
                    let (mut narrow, mut wide) = (bits(width, height), bits(width, height));
                    rasterize_in::<i64>(tile_min, width, height, &segments, radius, &mut narrow);
                    rasterize_in::<i128>(tile_min, width, height, &segments, radius, &mut wide);
                    assert_eq!(narrow, wide, "{width}x{height}, radius {radius}, tile at {x},{y}");
                    assert_eq!(narrow, oracle(tile_min, width, height, &segments, radius));
                }
            }
        }
    }

    #[test]
    fn the_plan_builder_shapes_raster_as_before() {
        // Short steps and the two radii the coverage plan uses.
        let segments = polyline(300, 9 * FX_SCALE, 0x51ed_270b);
        for radius in [7 * FX_SCALE, 2 * FX_SCALE] {
            let tile_min = Point { x: -3, y: 11 };
            let raster =
                rasterize_capsules(tile_min, MAX_TILE_DIM, MAX_TILE_DIM, &segments, radius);
            let mut wide = bits(MAX_TILE_DIM, MAX_TILE_DIM);
            rasterize_in::<i128>(
                tile_min,
                MAX_TILE_DIM,
                MAX_TILE_DIM,
                &segments,
                radius,
                &mut wide,
            );
            assert_eq!(raster, coverage_pixels(wide));
            assert_eq!(raster, oracle_coverage(tile_min, &segments, radius));
            // Whole pixels are where a later segment meets nothing left to hit.
            assert!(raster.contains(&255), "the polyline covers whole pixels");
        }
    }

    #[test]
    fn larger_shapes_stay_on_the_wide_arithmetic() {
        let limit = CAPSULE_I64_LIMIT_FX;
        let (a, b) = (FxPoint { x: 0, y: 0 }, FxPoint { x: limit, y: 0 });
        assert!(capsules_fit_i64(MAX_TILE_DIM, MAX_TILE_DIM, &[(a, b)], limit));
        let long = (a, FxPoint { x: limit + 1, y: 0 });
        assert!(!capsules_fit_i64(MAX_TILE_DIM, MAX_TILE_DIM, &[long], limit));
        let steep = (FxPoint { x: 0, y: i32::MIN }, a);
        assert!(!capsules_fit_i64(MAX_TILE_DIM, MAX_TILE_DIM, &[(a, b), steep], limit));
        assert!(!capsules_fit_i64(MAX_TILE_DIM, MAX_TILE_DIM, &[(a, b)], limit + 1));
        assert!(!capsules_fit_i64(MAX_TILE_DIM + 1, MAX_TILE_DIM, &[(a, b)], limit));
        let wide = rasterize_capsules(
            Point { x: 0, y: 0 },
            MAX_TILE_DIM + 1,
            MAX_TILE_DIM,
            &[long, (a, b)],
            limit + 1,
        );
        assert_eq!(wide.len(), usize::from(MAX_TILE_DIM + 1) * usize::from(MAX_TILE_DIM));
        assert!(wide.iter().any(|byte| *byte > 0));
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum TileKind {
    ShapingHalo,
    EdgeCore,
    NodeMask,
}

impl TileKind {
    pub fn rank(self) -> u8 {
        match self {
            Self::ShapingHalo => 0,
            Self::EdgeCore => 1,
            Self::NodeMask => 2,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum TileOwner {
    Edge(EdgeKey),
    Node(NodeId),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TileKey {
    pub kind: TileKind,
    pub owner: TileOwner,
    pub tile_x: i16,
    pub tile_y: i16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedTile {
    pub key: TileKey,
    pub bounds: Rectangle,
    pub width: u16,
    pub height: u16,
    pub mask: Vec<u8>,
    pub digest: u64,
}

impl GeneratedTile {
    pub fn logical_bytes(&self) -> usize {
        self.mask.len()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EdgeCurveRequest {
    pub key: EdgeKey,
    pub curve: Quadratic,
    pub halo: bool,
    pub core_radius_px: i32,
    pub halo_radius_px: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NodeMaskRequest {
    pub id: NodeId,
    pub center: Point,
    pub radius_px: i32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GraphCoveragePlan {
    pub tiles: Vec<GeneratedTile>,
    pub total_segments: usize,
    pub omitted_edges: usize,
    pub omitted_nodes: usize,
    pub omitted_tiles: usize,
}

fn shape_pixel_bounds(
    points: &[FxPoint],
    radius_fx: i32,
    canvas: Rectangle,
) -> Option<Rectangle> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for p in points {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    if min_x > max_x {
        return None;
    }
    let min_px_x = (min_x - radius_fx).div_euclid(FX_SCALE);
    let min_px_y = (min_y - radius_fx).div_euclid(FX_SCALE);
    let max_px_x = (max_x + radius_fx + FX_SCALE - 1).div_euclid(FX_SCALE);
    let max_px_y = (max_y + radius_fx + FX_SCALE - 1).div_euclid(FX_SCALE);
    let rect = Rectangle::from_coords(
        min_px_x.max(canvas.min.x),
        min_px_y.max(canvas.min.y),
        max_px_x.min(canvas.max.x),
        max_px_y.min(canvas.max.y),
    );
    if rect.is_empty() {
        None
    } else {
        Some(rect)
    }
}

fn generate_shape_tiles(
    key: TileKeyOwner,
    kind: TileKind,
    points: &[FxPoint],
    radius_fx: i32,
    canvas: Rectangle,
    plan: &mut GraphCoveragePlan,
) {
    let Some(shape_bounds) = shape_pixel_bounds(points, radius_fx, canvas) else {
        return;
    };
    let mut segments = Vec::with_capacity(points.len().saturating_sub(1));
    if points.len() == 1 {
        segments.push((points[0], points[0]));
    } else {
        for pair in points.windows(2) {
            segments.push((pair[0], pair[1]));
        }
    }
    let tx0 = shape_bounds.min.x.div_euclid(i32::from(MAX_TILE_DIM));
    let tx1 = (shape_bounds.max.x - 1).div_euclid(i32::from(MAX_TILE_DIM));
    let ty0 = shape_bounds.min.y.div_euclid(i32::from(MAX_TILE_DIM));
    let ty1 = (shape_bounds.max.y - 1).div_euclid(i32::from(MAX_TILE_DIM));
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let cell_min_x = tx * i32::from(MAX_TILE_DIM);
            let cell_min_y = ty * i32::from(MAX_TILE_DIM);
            let tile_bounds = Rectangle::from_coords(
                cell_min_x.max(shape_bounds.min.x),
                cell_min_y.max(shape_bounds.min.y),
                (cell_min_x + i32::from(MAX_TILE_DIM)).min(shape_bounds.max.x),
                (cell_min_y + i32::from(MAX_TILE_DIM)).min(shape_bounds.max.y),
            );
            if tile_bounds.is_empty() {
                continue;
            }
            if plan.tiles.len() >= MAX_TILES_PER_GRAPH {
                plan.omitted_tiles += 1;
                continue;
            }
            let width = tile_bounds.dx().min(i32::from(MAX_TILE_DIM)) as u16;
            let height = tile_bounds.dy().min(i32::from(MAX_TILE_DIM)) as u16;
            let mask = rasterize_capsules(
                tile_bounds.min,
                width,
                height,
                &segments,
                radius_fx,
            );
            let digest = mask_digest(width, height, &mask);
            let tile_key = match key {
                TileKeyOwner::Edge(edge) => TileKey {
                    kind,
                    owner: TileOwner::Edge(edge),
                    tile_x: tx as i16,
                    tile_y: ty as i16,
                },
                TileKeyOwner::Node(id) => TileKey {
                    kind,
                    owner: TileOwner::Node(id),
                    tile_x: tx as i16,
                    tile_y: ty as i16,
                },
            };
            plan.tiles.push(GeneratedTile {
                key: tile_key,
                bounds: tile_bounds,
                width,
                height,
                mask,
                digest,
            });
        }
    }
}

enum TileKeyOwner {
    Edge(EdgeKey),
    Node(NodeId),
}

pub fn build_coverage_plan(
    curves: &[EdgeCurveRequest],
    nodes: &[NodeMaskRequest],
    canvas: Rectangle,
) -> GraphCoveragePlan {
    let canvas = canvas.canonical();
    let mut plan = GraphCoveragePlan::default();
    if canvas.is_empty() {
        return plan;
    }
    let mut ordered_curves: Vec<&EdgeCurveRequest> = curves.iter().collect();
    ordered_curves.sort_by(|a, b| a.key.cmp(&b.key));
    let mut ordered_nodes: Vec<&NodeMaskRequest> = nodes.iter().collect();
    ordered_nodes.sort_by_key(|node| node.id);

    let mut flattened: Vec<Option<Vec<FxPoint>>> = Vec::with_capacity(ordered_curves.len());
    for request in &ordered_curves {
        let points = flatten_quadratic(request.curve);
        let segments = points.len().saturating_sub(1);
        if plan.total_segments + segments > MAX_SEGMENTS_PER_GRAPH {
            plan.omitted_edges += 1;
            flattened.push(None);
            continue;
        }
        plan.total_segments += segments;
        flattened.push(Some(points));
    }

    for (request, points) in ordered_curves.iter().zip(flattened.iter()) {
        if !request.halo {
            continue;
        }
        let Some(points) = points else { continue };
        generate_shape_tiles(
            TileKeyOwner::Edge(request.key),
            TileKind::ShapingHalo,
            points,
            request.halo_radius_px.max(1) * FX_SCALE,
            canvas,
            &mut plan,
        );
    }
    for (request, points) in ordered_curves.iter().zip(flattened.iter()) {
        let Some(points) = points else { continue };
        generate_shape_tiles(
            TileKeyOwner::Edge(request.key),
            TileKind::EdgeCore,
            points,
            request.core_radius_px.max(1) * FX_SCALE,
            canvas,
            &mut plan,
        );
    }
    for node in ordered_nodes {
        if plan.total_segments + 1 > MAX_SEGMENTS_PER_GRAPH {
            plan.omitted_nodes += 1;
            continue;
        }
        plan.total_segments += 1;
        let points = [FxPoint::from_px(node.center.x, node.center.y)];
        generate_shape_tiles(
            TileKeyOwner::Node(node.id),
            TileKind::NodeMask,
            &points,
            node.radius_px.max(1) * FX_SCALE,
            canvas,
            &mut plan,
        );
    }
    plan
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AtlasInsertError {
    TileTooLarge,
    BudgetExhausted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AtlasTileEntry {
    pub key: TileKey,
    pub width: u16,
    pub height: u16,
    pub bytes: usize,
    pub digest: u64,
    pub generation: u64,
    pub last_used: u64,
    pub mask: Vec<u8>,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct AtlasCacheStats {
    pub inserts: u64,
    pub pins: u64,
    pub evictions: u64,
    pub rejected: u64,
}

#[derive(Clone, Debug)]
pub struct CoverageAtlas {
    max_bytes: usize,
    entries: BTreeMap<TileKey, AtlasTileEntry>,
    used_bytes: usize,
    current_generation: u64,
    access_counter: u64,
    pub stats: AtlasCacheStats,
}

impl CoverageAtlas {
    pub fn new() -> Self {
        Self::with_limit(ATLAS_MAX_BYTES)
    }

    pub fn with_limit(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            entries: BTreeMap::new(),
            used_bytes: 0,
            current_generation: 0,
            access_counter: 0,
            stats: AtlasCacheStats::default(),
        }
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn current_generation(&self) -> u64 {
        self.current_generation
    }

    pub fn begin_frame(&mut self, generation: u64) {
        self.current_generation = generation;
    }

    pub fn get(&self, key: &TileKey) -> Option<&AtlasTileEntry> {
        self.entries.get(key)
    }

    pub fn contains(&self, key: &TileKey) -> bool {
        self.entries.contains_key(key)
    }

    pub fn is_current_frame_pinned(&self, key: &TileKey) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| entry.generation == self.current_generation)
    }

    fn evict_one_stale(&mut self) -> bool {
        let victim = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.generation != self.current_generation)
            .min_by_key(|(key, entry)| (entry.last_used, **key))
            .map(|(key, _)| *key);
        if let Some(key) = victim {
            if let Some(entry) = self.entries.remove(&key) {
                self.used_bytes = self.used_bytes.saturating_sub(entry.bytes);
                self.stats.evictions += 1;
                return true;
            }
        }
        false
    }

    pub fn evict_stale(&mut self) -> usize {
        let mut removed = 0;
        loop {
            if !self.evict_one_stale() {
                break;
            }
            removed += 1;
        }
        removed
    }

    pub fn insert_or_pin(&mut self, tile: &GeneratedTile) -> Result<(), AtlasInsertError> {
        let bytes = tile.logical_bytes();
        if bytes > self.max_bytes || bytes > usize::from(MAX_TILE_DIM) * usize::from(MAX_TILE_DIM)
            || tile.width == 0
            || tile.height == 0
            || tile.width > MAX_TILE_DIM
            || tile.height > MAX_TILE_DIM
        {
            self.stats.rejected += 1;
            return Err(AtlasInsertError::TileTooLarge);
        }
        self.access_counter += 1;
        let access = self.access_counter;
        if let Some(existing) = self.entries.get(&tile.key) {
            if existing.bytes == bytes && existing.digest == tile.digest {
                if let Some(entry) = self.entries.get_mut(&tile.key) {
                    entry.generation = self.current_generation;
                    entry.last_used = access;
                }
                self.stats.pins += 1;
                return Ok(());
            }
        }
        if let Some(old) = self.entries.remove(&tile.key) {
            self.used_bytes = self.used_bytes.saturating_sub(old.bytes);
        }
        while self.used_bytes + bytes > self.max_bytes {
            if !self.evict_one_stale() {
                self.stats.rejected += 1;
                return Err(AtlasInsertError::BudgetExhausted);
            }
        }
        self.entries.insert(
            tile.key,
            AtlasTileEntry {
                key: tile.key,
                width: tile.width,
                height: tile.height,
                bytes,
                digest: tile.digest,
                generation: self.current_generation,
                last_used: access,
                mask: tile.mask.clone(),
            },
        );
        self.used_bytes += bytes;
        self.stats.inserts += 1;
        Ok(())
    }
}

impl Default for CoverageAtlas {
    fn default() -> Self {
        Self::new()
    }
}
