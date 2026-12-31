#![forbid(unsafe_code)]

//! Retained meshviz UI state, complete-scene model, inspector, and scheduler.

use std::cell::{Ref, RefCell};

use r9_draw::{Color, Point, Rectangle};
use r9_gpui::{
    AtlasKind, AtlasRect, AtlasTile, FrameLayout, FrameLayoutSource, FramePipeline,
    LayoutHitbox, LayoutLayer, LayoutText, MonochromeSprite, PresentedFrame,
    PrepaintFrame, Quad, R9Window, Scene as GpuiScene, ScenePrimitive,
};
use r9_gpui::text::TextPainter;

use crate::collector::{
    Collector, CollectorOutcome, PeerTarget, ProbeRequest, ProbeTransport,
};
use crate::layout::{
    build_coverage_plan, EdgeCurveRequest, EdgeKey, EdgeSample, GraphCoveragePlan, GraphLayout,
    GraphModel, LayoutSnapshot, NodeId, NodeMaskRequest, ReconstructionProvenance, TileKind,
    TileKey, TileOwner, FNV_OFFSET, fnv1a64,
};

pub const FP10_ONE: u16 = 1024;
pub const HEADER_HEIGHT: i32 = 36;
pub const INSPECTOR_WIDTH: i32 = 300;

pub const COLOR_BACKGROUND: Color = Color::rgba(11, 16, 24, 255);
pub const COLOR_HEADER_BG: Color = Color::rgba(22, 30, 42, 255);
pub const COLOR_CANVAS_BG: Color = Color::rgba(14, 21, 31, 255);
pub const COLOR_INSPECTOR_BG: Color = Color::rgba(20, 27, 38, 255);
pub const COLOR_CHROME_TEXT: Color = Color::rgba(205, 216, 230, 255);
pub const COLOR_INSPECTOR_SELECTION: Color = Color::rgba(48, 78, 112, 255);
pub const COLOR_HALO_VIOLET: Color = Color::rgba(163, 73, 233, 115);
pub const COLOR_CORE_HEALTHY: Color = Color::rgba(30, 200, 189, 219);
pub const COLOR_CORE_AMBER: Color = Color::rgba(255, 193, 7, 255);
pub const COLOR_DEGRADED_AMBER: Color = Color::rgba(255, 166, 0, 255);
pub const COLOR_NODE_LOCAL: Color = Color::rgba(197, 216, 247, 255);
pub const COLOR_NODE_PEER: Color = Color::rgba(144, 164, 190, 255);
pub const COLOR_NODE_LABEL: Color = Color::rgba(220, 228, 240, 255);

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum CongestionRegime {
    Nominal,
    ElasticHeadroom,
    MildQueueing,
    HeavyCongestion,
}

impl CongestionRegime {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nominal => "Nominal",
            Self::ElasticHeadroom => "ElasticHeadroom",
            Self::MildQueueing => "MildQueueing",
            Self::HeavyCongestion => "HeavyCongestion",
        }
    }
}

fn lerp_down_u16(start: u32, end: u32, pos: u32, span: u32) -> u16 {
    if pos >= span || span == 0 {
        return end as u16;
    }
    let delta = start.saturating_sub(end);
    (start - ((delta * pos) / span)) as u16
}

pub fn format_fp10(fp10: u16) -> String {
    let hundredths = (u32::from(fp10) * 100 + 512) / 1024;
    format!("{}.{:02}x", hundredths / 100, hundredths % 100)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct InspectorData {
    pub regime: CongestionRegime,
    pub base_fp10: [u16; 4],
    pub elastic_fp10: [u16; 4],
    pub member_metadata_fp10: u16,
    pub wire_feedback_scale_q8: u8,
    pub server_shaping_active: bool,
    pub heavy_congestion: bool,
    pub anon_bulk_gated: bool,
    pub policy_seq: u64,
    pub provenance: ReconstructionProvenance,
}

pub fn derive_provenance(sample: &EdgeSample) -> ReconstructionProvenance {
    if let Some(override_provenance) = sample.provenance_override {
        return override_provenance;
    }
    if sample.stale {
        ReconstructionProvenance::Stale
    } else if sample.prev_drop_count.is_none() {
        ReconstructionProvenance::UnknownDrops
    } else if sample.srtt_us == 0 {
        ReconstructionProvenance::ColdAnchored
    } else {
        ReconstructionProvenance::ConservativeAnchor
    }
}

pub fn reconstruct_inspector(sample: &EdgeSample) -> InspectorData {
    let server_shaping_active = sample.shaping_active();
    let delta_drops =
        sample.prev_drop_count.map_or(0, |prev| sample.drop_count.saturating_sub(prev));
    let provenance = derive_provenance(sample);

    let heavy_base = [1024u16, 665, 256, 51];
    let (mut regime, mut base, mut elastic) = if delta_drops > 0 {
        (CongestionRegime::HeavyCongestion, heavy_base, heavy_base)
    } else if sample.srtt_us == 0 {
        (CongestionRegime::Nominal, [1024; 4], [1024; 4])
    } else {
        let min_rtt = u64::from(sample.min_rtt_us.max(125));
        let srtt = u64::from(sample.srtt_us.max(125));
        let rttvar = u64::from(sample.rttvar_us);
        let q_fp10 = ((srtt * 1024) / min_rtt) as u32;
        let j_fp10 = ((rttvar * 1024) / srtt) as u32;
        let peak_bps = sample.rx_bps.max(sample.tx_bps);
        let bdp_bytes =
            ((peak_bps.saturating_mul(min_rtt.max(250))) / 1_000_000).max(16_384);
        let under_bdp = u64::from(sample.inflight_bytes) <= bdp_bytes;

        if q_fp10 > 1638 {
            let pos = q_fp10.saturating_sub(1638);
            let span = 614;
            let b = [
                1024,
                lerp_down_u16(1024, 665, pos, span),
                lerp_down_u16(768, 256, pos, span),
                lerp_down_u16(154, 51, pos, span),
            ];
            (CongestionRegime::HeavyCongestion, b, b)
        } else if q_fp10 > 1280 || j_fp10 > 358 {
            let pos =
                if q_fp10 > 1280 { q_fp10 - 1280 } else { (j_fp10 - 358).min(358) };
            let span = 358;
            let b = [
                1024,
                1024,
                lerp_down_u16(1024, 768, pos, span),
                lerp_down_u16(1024, 154, pos, span),
            ];
            (CongestionRegime::MildQueueing, b, b)
        } else {
            let elastic_available =
                under_bdp && j_fp10 <= 256 && !server_shaping_active;
            let pos = q_fp10.saturating_sub(1177);
            let span = 103;
            let e1 = if elastic_available {
                lerp_down_u16(2048, 1024, pos, span)
            } else {
                1024
            };
            let e2 = if elastic_available {
                lerp_down_u16(1536, 1024, pos, span)
            } else {
                1024
            };
            let regime = if e1 > 1024 || e2 > 1024 {
                CongestionRegime::ElasticHeadroom
            } else {
                CongestionRegime::Nominal
            };
            (regime, [1024; 4], [1024, e1, e2, 1024])
        }
    };

    if server_shaping_active {
        let q8 = u32::from(sample.feedback_scale_q8);
        let wire_c3 = if q8 <= 13 {
            51u16
        } else {
            (((q8 * 1024 + 127) / 255).clamp(51, 1024)) as u16
        };
        if wire_c3 + 16 < base[3] {
            base[3] = wire_c3;
            if q8 < 38 {
                regime = CongestionRegime::HeavyCongestion;
                let t_num = q8.saturating_sub(13);
                base[1] = (665 + (359 * t_num) / 25).min(u32::from(base[1])) as u16;
                base[2] = (256 + (512 * t_num) / 25).min(u32::from(base[2])) as u16;
            } else {
                if matches!(
                    regime,
                    CongestionRegime::Nominal | CongestionRegime::ElasticHeadroom
                ) {
                    regime = CongestionRegime::MildQueueing;
                }
                let t_num = q8.saturating_sub(38);
                base[2] = (768 + (256 * t_num) / 217).min(u32::from(base[2])) as u16;
            }
            elastic = base;
        }
    }

    let heavy_congestion = regime == CongestionRegime::HeavyCongestion;
    InspectorData {
        regime,
        base_fp10: base,
        elastic_fp10: elastic,
        member_metadata_fp10: FP10_ONE,
        wire_feedback_scale_q8: sample.feedback_scale_q8,
        server_shaping_active,
        heavy_congestion,
        anon_bulk_gated: heavy_congestion || base[3] <= 51,
        policy_seq: sample.policy_seq,
        provenance,
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ChromeGeometry {
    pub screen: Rectangle,
    pub header: Rectangle,
    pub canvas: Rectangle,
    pub inspector: Rectangle,
}

pub fn chrome_geometry(screen: Rectangle) -> ChromeGeometry {
    let screen = screen.canonical();
    if screen.is_empty() {
        return ChromeGeometry {
            screen,
            header: Rectangle::default(),
            canvas: Rectangle::default(),
            inspector: Rectangle::default(),
        };
    }
    let header_h = HEADER_HEIGHT.min(screen.dy());
    let header =
        Rectangle::from_coords(screen.min.x, screen.min.y, screen.max.x, screen.min.y + header_h);
    let body_min_y = header.max.y;
    let inspector_w = INSPECTOR_WIDTH.min(screen.dx() / 2);
    let split_x = screen.max.x - inspector_w;
    let canvas = Rectangle::from_coords(screen.min.x, body_min_y, split_x, screen.max.y);
    let inspector = Rectangle::from_coords(split_x, body_min_y, screen.max.x, screen.max.y);
    ChromeGeometry { screen, header, canvas: canvas.canonical(), inspector: inspector.canonical() }
}

/// The coverage plan of the last frame and exactly what it was built from.
/// A frame whose viewport, layout and edge flags are equal to these reuses
/// the plan instead of rasterising every tile again.
#[derive(Clone, Debug)]
struct CoverageCache {
    viewport: Rectangle,
    curves: Vec<EdgeCurveRequest>,
    nodes: Vec<NodeMaskRequest>,
    geometry: ChromeGeometry,
    plan: GraphCoveragePlan,
}

#[derive(Clone, Debug)]
pub struct MeshVizState {
    pub graph: GraphModel,
    pub layout: GraphLayout,
    pub selected_edge: Option<EdgeKey>,
    pub viewport: Rectangle,
    coverage: RefCell<Option<CoverageCache>>,
}

impl MeshVizState {
    pub fn new(graph: GraphModel, viewport: Rectangle) -> Self {
        let mut state = Self {
            graph,
            layout: GraphLayout::new(),
            selected_edge: None,
            viewport: viewport.canonical(),
            coverage: RefCell::new(None),
        };
        state.sync_layout();
        state
    }

    pub fn empty(viewport: Rectangle) -> Self {
        Self::new(GraphModel::default(), viewport)
    }

    pub fn sync_layout(&mut self) {
        self.layout.sync(&self.graph);
        self.layout.settle(&self.graph, 4);
    }

    fn prune_selection(&mut self) {
        if let Some(key) = self.selected_edge {
            if !self.graph.edges.contains_key(&key) {
                self.selected_edge = None;
            }
        }
    }

    pub fn set_viewport(&mut self, viewport: Rectangle) {
        self.viewport = viewport.canonical();
    }

    pub fn add_node(&mut self, id: NodeId, label: impl Into<String>) {
        self.graph.add_node(id, label);
        self.sync_layout();
    }

    pub fn insert_edge(&mut self, sample: EdgeSample) -> EdgeKey {
        let key = self.graph.insert_edge(sample);
        self.sync_layout();
        key
    }

    pub fn remove_edge(&mut self, key: &EdgeKey) -> bool {
        let removed = self.graph.remove_edge(key);
        self.prune_selection();
        self.sync_layout();
        removed
    }

    pub fn remove_node(&mut self, id: NodeId) -> bool {
        let removed = self.graph.remove_node(id);
        self.prune_selection();
        self.sync_layout();
        removed
    }

    pub fn replace_reporter_table(
        &mut self,
        reporter: NodeId,
        samples: impl IntoIterator<Item = EdgeSample>,
    ) -> usize {
        let removed = self.graph.replace_reporter_table(reporter, samples);
        self.prune_selection();
        self.sync_layout();
        removed
    }

    pub fn remove_reporter(&mut self, reporter: NodeId) -> usize {
        let removed = self.graph.remove_reporter(reporter);
        self.prune_selection();
        self.sync_layout();
        removed
    }

    pub fn clear_graph(&mut self) {
        self.graph.clear();
        self.selected_edge = None;
        self.sync_layout();
    }

    pub fn select_edge(&mut self, key: Option<EdgeKey>) {
        self.selected_edge = key.filter(|candidate| self.graph.edges.contains_key(candidate));
    }

    pub fn clear_selection(&mut self) {
        self.selected_edge = None;
    }

    pub fn set_edge_degraded(&mut self, key: &EdgeKey, degraded: bool) -> bool {
        let Some(sample) = self.graph.edge_mut(key) else {
            return false;
        };
        if degraded {
            sample.flags |= crate::layout::EDGE_FLAG_DEGRADED;
        } else {
            sample.flags &= !crate::layout::EDGE_FLAG_DEGRADED;
        }
        true
    }

    pub fn set_edge_shaping(&mut self, key: &EdgeKey, shaping: bool) -> bool {
        let Some(sample) = self.graph.edge_mut(key) else {
            return false;
        };
        if shaping {
            sample.flags |= crate::layout::EDGE_FLAG_RBAC_SHAPING;
        } else {
            self.clear_shaping(key);
            return true;
        }
        true
    }

    pub fn clear_shaping(&mut self, key: &EdgeKey) -> bool {
        let Some(sample) = self.graph.edge_mut(key) else {
            return false;
        };
        sample.flags &= !crate::layout::EDGE_FLAG_RBAC_SHAPING;
        sample.feedback_scale_q8 = 255;
        true
    }

    pub fn clear_degraded(&mut self, key: &EdgeKey) -> bool {
        self.set_edge_degraded(key, false)
    }

    pub fn selected_inspector(&self) -> Option<InspectorData> {
        let key = self.selected_edge?;
        let sample = self.graph.edge(&key)?;
        Some(reconstruct_inspector(sample))
    }

    pub fn layout_snapshot_for(&self, canvas: Rectangle) -> LayoutSnapshot {
        self.layout.snapshot(&self.graph, canvas)
    }

    /// The plan for `viewport`, built again only when what it depends on
    /// has changed since the last frame.  Held borrowed for the caller.
    fn cached_coverage(&self, viewport: Rectangle) -> Ref<'_, CoverageCache> {
        let geometry = chrome_geometry(viewport);
        let snapshot = self.layout_snapshot_for(geometry.canvas);
        let mut curves = Vec::with_capacity(snapshot.edges.len());
        for (key, edge) in &snapshot.edges {
            let (halo, core_radius_px, halo_radius_px) =
                self.graph.edge(key).map_or((false, 2, 7), |sample| (sample.halo_active(), 2, 7));
            curves.push(EdgeCurveRequest {
                key: *key,
                curve: edge.curve,
                halo,
                core_radius_px,
                halo_radius_px,
            });
        }
        let nodes: Vec<NodeMaskRequest> = snapshot
            .nodes
            .iter()
            .map(|(id, point)| NodeMaskRequest { id: *id, center: *point, radius_px: 5 })
            .collect();
        {
            let mut cache = self.coverage.borrow_mut();
            if !cache.as_ref().is_some_and(|cached| {
                cached.viewport == viewport && cached.curves == curves && cached.nodes == nodes
            }) {
                let plan = build_coverage_plan(&curves, &nodes, geometry.canvas);
                *cache = Some(CoverageCache { viewport, curves, nodes, geometry, plan });
            }
        }
        // Borrowed and set: nothing unwinds between the two borrows.
        Ref::map(self.coverage.borrow(), |cached| {
            cached.as_ref().expect("the coverage cache was just set")
        })
    }

    pub fn coverage_plan_for(&self, viewport: Rectangle) -> (ChromeGeometry, GraphCoveragePlan) {
        let cached = self.cached_coverage(viewport);
        (cached.geometry, cached.plan.clone())
    }

    pub fn build_scene(&self) -> SceneModel {
        self.build_scene_for(self.viewport)
    }

    pub fn render_model(&self) -> SceneModel {
        self.build_scene()
    }

    pub fn build_scene_for(&self, viewport: Rectangle) -> SceneModel {
        let geometry = chrome_geometry(viewport);
        let snapshot = self.layout_snapshot_for(geometry.canvas);
        let cached = self.cached_coverage(viewport);
        let plan = &cached.plan;
        let mut model = SceneModel::new(geometry.screen, COLOR_BACKGROUND);

        model.push(SceneInstruction::solid(
            PrimitiveRole::Background,
            geometry.screen,
            geometry.screen,
            COLOR_BACKGROUND,
        ));

        let chrome_clip = geometry.screen;
        model.push(SceneInstruction::solid(
            PrimitiveRole::Panel,
            geometry.header,
            chrome_clip,
            COLOR_HEADER_BG,
        ));
        model.push(SceneInstruction::solid(
            PrimitiveRole::Panel,
            geometry.canvas,
            chrome_clip,
            COLOR_CANVAS_BG,
        ));
        model.push(SceneInstruction::solid(
            PrimitiveRole::Panel,
            geometry.inspector,
            chrome_clip,
            COLOR_INSPECTOR_BG,
        ));
        let header_text = Rectangle::from_coords(
            geometry.header.min.x + 10,
            geometry.header.min.y + 10,
            geometry.header.min.x + 210,
            geometry.header.min.y + 24,
        );
        model.push_text(
            PrimitiveRole::Chrome,
            header_text,
            chrome_clip,
            COLOR_CHROME_TEXT,
            "Mesh Telemetry",
        );
        let inspector_title = Rectangle::from_coords(
            geometry.inspector.min.x + 8,
            geometry.inspector.min.y + 8,
            geometry.inspector.max.x - 8,
            geometry.inspector.min.y + 22,
        );
        model.push_text(
            PrimitiveRole::Chrome,
            inspector_title,
            geometry.inspector,
            COLOR_CHROME_TEXT,
            "Inspector",
        );

        let canvas_clip = geometry.canvas;
        for tile in &plan.tiles {
            let (role, color) = match tile.key.kind {
                TileKind::ShapingHalo => (PrimitiveRole::ShapingHalo, COLOR_HALO_VIOLET),
                TileKind::EdgeCore => {
                    let color = match tile.key.owner {
                        TileOwner::Edge(key) => self
                            .graph
                            .edge(&key)
                            .map_or(COLOR_CORE_HEALTHY, edge_core_color),
                        TileOwner::Node(_) => COLOR_CORE_HEALTHY,
                    };
                    (PrimitiveRole::EdgeCore, color)
                }
                TileKind::NodeMask => {
                    let color = match tile.key.owner {
                        TileOwner::Node(id) if self.graph.is_local(id) => COLOR_NODE_LOCAL,
                        _ => COLOR_NODE_PEER,
                    };
                    (PrimitiveRole::NodeMask, color)
                }
            };
            model.push(SceneInstruction::sprite(
                role,
                tile.bounds,
                canvas_clip,
                color,
                tile.key,
                tile.digest,
                (tile.width, tile.height),
                tile.mask.clone(),
            ));
        }

        for (id, point) in &snapshot.nodes {
            let label = self.graph.label(*id);
            let width = ((label.chars().count() as i32) * 8).max(24);
            let bounds = Rectangle::from_coords(
                point.x + 8,
                point.y - 6,
                point.x + 8 + width,
                point.y + 6,
            );
            model.push_text(
                PrimitiveRole::NodeLabel,
                bounds,
                canvas_clip,
                COLOR_NODE_LABEL,
                &label,
            );
        }

        if let Some(inspector) = self.selected_inspector() {
            let selection = Rectangle::from_coords(
                geometry.inspector.min.x + 4,
                geometry.inspector.min.y + 26,
                geometry.inspector.max.x - 4,
                geometry.inspector.min.y + 44,
            );
            model.push(SceneInstruction::solid(
                PrimitiveRole::InspectorSelection,
                selection,
                geometry.inspector,
                COLOR_INSPECTOR_SELECTION,
            ));
            let lines = inspector_lines(&inspector);
            let line_x = geometry.inspector.min.x + 8;
            let line_w = (geometry.inspector.dx() - 16).max(0);
            let mut y = geometry.inspector.min.y + 50;
            for line in lines {
                let bounds = Rectangle::from_coords(line_x, y, line_x + line_w, y + 12);
                model.push_text(
                    PrimitiveRole::InspectorText,
                    bounds,
                    geometry.inspector,
                    COLOR_CHROME_TEXT,
                    &line,
                );
                y += 16;
            }
        }

        model
    }

    pub fn frame_layout(&self) -> FrameLayout {
        self.build_scene().to_frame_layout()
    }

    /// Hit-test the nearest edge curve within 14 px of `(x, y)`, returning
    /// `None` for clicks outside the graph canvas or away from every edge.
    pub fn hit_test_edge(&self, x: i32, y: i32) -> Option<EdgeKey> {
        let geometry = chrome_geometry(self.viewport);
        if !geometry.canvas.contains(Point::new(x, y)) {
            return None;
        }
        let snapshot = self.layout_snapshot_for(geometry.canvas);
        let mut best: Option<(i64, EdgeKey)> = None;
        for (key, edge) in &snapshot.edges {
            let curve = edge.curve;
            let mut min_d2 = i64::MAX;
            const SAMPLES: i64 = 24;
            for step in 0..=SAMPLES {
                let t = step;
                let u = SAMPLES - t;
                let den = SAMPLES * SAMPLES;
                let px = (u * u * i64::from(curve.p0.x)
                    + 2 * u * t * i64::from(curve.ctrl.x)
                    + t * t * i64::from(curve.p1.x))
                    / den;
                let py = (u * u * i64::from(curve.p0.y)
                    + 2 * u * t * i64::from(curve.ctrl.y)
                    + t * t * i64::from(curve.p1.y))
                    / den;
                let dx = px - i64::from(x);
                let dy = py - i64::from(y);
                min_d2 = min_d2.min(dx * dx + dy * dy);
            }
            if min_d2 <= 14 * 14
                && best.is_none_or(|(best_d2, _)| min_d2 < best_d2)
            {
                best = Some((min_d2, *key));
            }
        }
        best.map(|(_, key)| key)
    }
}

impl FrameLayoutSource for MeshVizState {
    fn layout_frame(&self, screen: Rectangle) -> FrameLayout {
        self.build_scene_for(screen).to_frame_layout()
    }
}

fn edge_core_color(sample: &EdgeSample) -> Color {
    if sample.is_degraded() {
        return COLOR_DEGRADED_AMBER;
    }
    let high_rtt = sample.srtt_us > 0
        && sample.min_rtt_us > 0
        && u64::from(sample.srtt_us) * 1024 > u64::from(sample.min_rtt_us) * 1280;
    let high_jitter = sample.srtt_us > 0
        && u64::from(sample.rttvar_us) * 1024 > u64::from(sample.srtt_us) * 358;
    if high_rtt || high_jitter {
        COLOR_CORE_AMBER
    } else {
        COLOR_CORE_HEALTHY
    }
}

pub fn inspector_lines(data: &InspectorData) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("Regime: {:?}", data.regime));
    let names = ["Critical", "Member", "Roads", "Anon"];
    for (idx, name) in names.iter().enumerate() {
        lines.push(format!("{name}: {}", format_fp10(data.base_fp10[idx])));
    }
    let show_elastic = data.regime == CongestionRegime::ElasticHeadroom
        || data.elastic_fp10[1] > data.base_fp10[1]
        || data.elastic_fp10[2] > data.base_fp10[2];
    if show_elastic {
        lines.push(format!(
            "Elastic Member ceiling: {}",
            format_fp10(data.elastic_fp10[1])
        ));
        lines.push(format!(
            "Elastic Roads ceiling: {}",
            format_fp10(data.elastic_fp10[2])
        ));
    }
    lines.push(format!(
        "Member metadata immunity: {} meta",
        format_fp10(data.member_metadata_fp10)
    ));
    if data.heavy_congestion {
        lines.push(format!(
            "Member heavy: {} bulk / {} meta",
            format_fp10(data.base_fp10[1]),
            format_fp10(data.member_metadata_fp10)
        ));
    }
    lines.push(format!(
        "Anon bulk gating: {}",
        if data.anon_bulk_gated { "DenyBulkOnCongestion" } else { "Allowed" }
    ));
    lines.push(format!("Policy seq: {}", data.policy_seq));
    lines.push(format!("Q8 anchor: {}/255", data.wire_feedback_scale_q8));
    lines.push(format!("Provenance: {:?}", data.provenance));
    lines
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum PrimitiveRole {
    Background,
    Panel,
    Chrome,
    ShapingHalo,
    EdgeCore,
    NodeMask,
    NodeLabel,
    InspectorSelection,
    InspectorText,
}

impl PrimitiveRole {
    pub fn rank(self) -> u8 {
        match self {
            Self::Background => 0,
            Self::Panel => 1,
            Self::Chrome => 2,
            Self::ShapingHalo => 3,
            Self::EdgeCore => 4,
            Self::NodeMask => 5,
            Self::NodeLabel => 6,
            Self::InspectorSelection => 7,
            Self::InspectorText => 8,
        }
    }

    pub fn is_graph(self) -> bool {
        matches!(
            self,
            Self::ShapingHalo | Self::EdgeCore | Self::NodeMask | Self::NodeLabel
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneInstruction {
    pub role: PrimitiveRole,
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub color: Color,
    pub tile: Option<TileKey>,
    pub mask_digest: Option<u64>,
    pub tile_size: Option<(u16, u16)>,
    pub mask: Vec<u8>,
    pub text: Option<String>,
}

impl SceneInstruction {
    fn clipped_bounds(bounds: Rectangle, clip: Rectangle) -> Option<Rectangle> {
        let bounds = bounds.canonical();
        let clip = clip.canonical();
        if clip.is_empty() {
            return None;
        }
        let clipped = bounds.intersect(clip)?;
        if clipped.is_empty() {
            None
        } else {
            Some(clipped)
        }
    }

    fn solid(role: PrimitiveRole, bounds: Rectangle, clip: Rectangle, color: Color) -> Self {
        let clip = clip.canonical();
        let bounds = Self::clipped_bounds(bounds, clip)
            .unwrap_or_else(|| Rectangle::new(clip.min, clip.min));
        Self {
            role,
            bounds,
            clip,
            color,
            tile: None,
            mask_digest: None,
            tile_size: None,
            mask: Vec::new(),
            text: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sprite(
        role: PrimitiveRole,
        bounds: Rectangle,
        clip: Rectangle,
        color: Color,
        tile: TileKey,
        digest: u64,
        size: (u16, u16),
        mask: Vec<u8>,
    ) -> Self {
        let clip = clip.canonical();
        let bounds = Self::clipped_bounds(bounds, clip)
            .unwrap_or_else(|| Rectangle::new(clip.min, clip.min));
        Self {
            role,
            bounds,
            clip,
            color,
            tile: Some(tile),
            mask_digest: Some(digest),
            tile_size: Some(size),
            mask,
            text: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneModel {
    pub screen: Rectangle,
    pub background: Color,
    pub instructions: Vec<SceneInstruction>,
}

impl SceneModel {
    pub fn new(screen: Rectangle, background: Color) -> Self {
        Self { screen: screen.canonical(), background, instructions: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.instructions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty()
    }

    fn push(&mut self, instruction: SceneInstruction) {
        self.instructions.push(instruction);
    }

    fn push_text(
        &mut self,
        role: PrimitiveRole,
        bounds: Rectangle,
        clip: Rectangle,
        color: Color,
        text: &str,
    ) {
        let Some(bounds) = SceneInstruction::clipped_bounds(bounds, clip) else {
            return;
        };
        let mut instruction =
            SceneInstruction::solid(role, bounds, clip, color);
        instruction.text = Some(text.to_string());
        self.push(instruction);
    }

    pub fn instructions_of_role(&self, role: PrimitiveRole) -> Vec<&SceneInstruction> {
        self.instructions.iter().filter(|inst| inst.role == role).collect()
    }

    pub fn has_role(&self, role: PrimitiveRole) -> bool {
        self.instructions.iter().any(|inst| inst.role == role)
    }

    pub fn roles(&self) -> Vec<PrimitiveRole> {
        self.instructions.iter().map(|inst| inst.role).collect()
    }

    pub fn texts(&self) -> Vec<&str> {
        self.instructions
            .iter()
            .filter_map(|inst| inst.text.as_deref())
            .collect()
    }

    pub fn is_ordered(&self) -> bool {
        self.instructions
            .windows(2)
            .all(|pair| pair[0].role.rank() <= pair[1].role.rank())
    }

    pub fn oracle_summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "screen={}x{}@({},{}) background=0x{:08X}\n",
            self.screen.dx(),
            self.screen.dy(),
            self.screen.min.x,
            self.screen.min.y,
            self.background.0
        ));
        for (idx, inst) in self.instructions.iter().enumerate() {
            out.push_str(&format!(
                "[{idx}] role={:?} bounds=({},{},{},{}) clip=({},{},{},{}) color=0x{:08X}",
                inst.role,
                inst.bounds.min.x,
                inst.bounds.min.y,
                inst.bounds.max.x,
                inst.bounds.max.y,
                inst.clip.min.x,
                inst.clip.min.y,
                inst.clip.max.x,
                inst.clip.max.y,
                inst.color.0
            ));
            if let Some(tile) = inst.tile {
                let owner = match tile.owner {
                    TileOwner::Edge(key) => format!(
                        "edge:{}:{}:{}-{}",
                        key.reporter_node_id,
                        key.conv_id,
                        key.endpoints.0,
                        key.endpoints.1
                    ),
                    TileOwner::Node(id) => format!("node:{id}"),
                };
                out.push_str(&format!(
                    " tile={owner}/{:?}@{},{} size={}x{} digest={:016x}",
                    tile.kind,
                    tile.tile_x,
                    tile.tile_y,
                    inst.tile_size.map_or(0, |size| size.0),
                    inst.tile_size.map_or(0, |size| size.1),
                    inst.mask_digest.unwrap_or(0)
                ));
            }
            if let Some(text) = &inst.text {
                out.push_str(&format!(" text={text:?}"));
            }
            out.push('\n');
        }
        out
    }

    pub fn oracle_digest(&self) -> u64 {
        fnv1a64(self.oracle_summary().as_bytes())
    }

    pub fn oracle_tile_pixels(&self) -> Vec<(TileKey, u16, u16, &[u8])> {
        self.instructions
            .iter()
            .filter_map(|inst| {
                let tile = inst.tile?;
                let (width, height) = inst.tile_size?;
                Some((tile, width, height, inst.mask.as_slice()))
            })
            .collect()
    }

    /// Complete `r9-gpui` layout for the frame pipeline: one ordered layer
    /// per scene instruction, real text content for prepaint, and hitboxes for
    /// graph nodes/edges. The frame's background is carried on the layout.
    pub fn to_frame_layout(&self) -> FrameLayout {
        let mut layout = FrameLayout::new(self.screen).with_background(self.background);
        let mut layer_id = 1u32;
        for inst in &self.instructions {
            if matches!(inst.role, PrimitiveRole::Background) {
                continue;
            }
            let mut layer = LayoutLayer::new(layer_id, inst.bounds)
                .with_clip(inst.clip)
                .with_revision(u64::from(layer_id));
            match inst.role {
                PrimitiveRole::Background => {}
                PrimitiveRole::Panel
                | PrimitiveRole::Chrome
                | PrimitiveRole::InspectorSelection => {
                    if let Some(text) = &inst.text {
                        layer.push_text(LayoutText::at(
                            text.clone(),
                            inst.bounds.min.x,
                            inst.bounds.min.y,
                            inst.clip,
                            inst.color,
                            1,
                        ));
                    } else {
                        let mut quad = Quad::new(inst.bounds, inst.color);
                        quad.clip = inst.clip;
                        layer.push_primitive(ScenePrimitive::Quad(quad));
                    }
                }
                PrimitiveRole::ShapingHalo
                | PrimitiveRole::EdgeCore
                | PrimitiveRole::NodeMask => {
                    let (Some(tile), Some(size)) = (inst.tile, inst.tile_size) else {
                        layer_id += 1;
                        continue;
                    };
                    let atlas_tile = AtlasTile {
                        kind: AtlasKind::Monochrome,
                        rect: AtlasRect::new(0, 0, u32::from(size.0), u32::from(size.1)),
                        image: 0,
                    };
                    let mut sprite = MonochromeSprite::new(inst.bounds, atlas_tile, inst.color)
                        .with_mask(inst.mask.clone());
                    sprite.clip = inst.clip;
                    layer.push_primitive(ScenePrimitive::MonochromeSprite(sprite));
                    let hit_id = match tile.owner {
                        TileOwner::Edge(key) => edge_hitbox_id(key),
                        TileOwner::Node(node) => node_hitbox_id(node),
                    };
                    layer.push_hitbox(
                        LayoutHitbox::new(hit_id, inst.bounds).with_clip(inst.clip),
                    );
                }
                PrimitiveRole::NodeLabel | PrimitiveRole::InspectorText => {
                    if let Some(text) = &inst.text {
                        layer.push_text(LayoutText::at(
                            text.clone(),
                            inst.bounds.min.x,
                            inst.bounds.min.y,
                            inst.clip,
                            inst.color,
                            1,
                        ));
                    }
                }
            }
            layout.push_layer(layer);
            layer_id += 1;
        }
        layout
    }

    pub fn to_gpui_scene(&self) -> GpuiScene {
        let mut scene = GpuiScene::new(self.screen);
        scene.background = self.background;
        for inst in &self.instructions {
            match inst.role {
                PrimitiveRole::Background => {}
                PrimitiveRole::Panel
                | PrimitiveRole::Chrome
                | PrimitiveRole::InspectorSelection => {
                    let mut quad = Quad::new(inst.bounds, inst.color);
                    quad.clip = inst.clip;
                    scene.push(ScenePrimitive::Quad(quad));
                }
                PrimitiveRole::ShapingHalo
                | PrimitiveRole::EdgeCore
                | PrimitiveRole::NodeMask => {
                    let (Some(_tile), Some(size)) = (inst.tile, inst.tile_size) else {
                        continue;
                    };
                    let atlas_tile = AtlasTile {
                        kind: AtlasKind::Monochrome,
                        rect: AtlasRect::new(0, 0, u32::from(size.0), u32::from(size.1)),
                        image: 0,
                    };
                    let mut sprite = MonochromeSprite::new(
                        inst.bounds,
                        atlas_tile,
                        inst.color,
                    )
                    .with_mask(inst.mask.clone());
                    sprite.clip = inst.clip;
                    scene.push(ScenePrimitive::MonochromeSprite(sprite));
                }
                PrimitiveRole::NodeLabel | PrimitiveRole::InspectorText => {}
            }
        }
        scene
    }
}

pub fn node_hitbox_id(node: NodeId) -> u32 {
    0x4000_0000 | (node & 0x0fff_ffff)
}

pub fn edge_hitbox_id(key: EdgeKey) -> u32 {
    let mut bytes = Vec::with_capacity(24);
    bytes.extend_from_slice(&key.reporter_node_id.to_le_bytes());
    bytes.extend_from_slice(&key.conv_id.to_le_bytes());
    bytes.extend_from_slice(&key.endpoints.0.to_le_bytes());
    bytes.extend_from_slice(&key.endpoints.1.to_le_bytes());
    0x2000_0000 | ((fnv1a64(&bytes) as u32) & 0x1fff_ffff)
}

impl std::fmt::Display for SceneModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.oracle_summary())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmittedFrame {
    pub frame_id: u64,
    pub scene: SceneModel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MockPresenter {
    pub frames: Vec<SceneModel>,
    pub present_count: u64,
    pub last_frame_id: Option<u64>,
}

impl MockPresenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn present_complete(&mut self, frame_id: u64, scene: SceneModel) {
        self.present_count += 1;
        self.last_frame_id = Some(frame_id);
        self.frames.push(scene);
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SchedulerStats {
    pub requested: u64,
    pub scheduled_frames: u64,
    pub idle_frames: u64,
    pub builds: u64,
    pub submissions: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SceneScheduler {
    pending: bool,
    next_frame_id: u64,
    pub stats: SchedulerStats,
}

impl SceneScheduler {
    pub fn new() -> Self {
        Self { pending: false, next_frame_id: 1, stats: SchedulerStats::default() }
    }

    pub fn request_frame(&mut self) {
        self.stats.requested += 1;
        self.pending = true;
    }

    pub fn is_pending(&self) -> bool {
        self.pending
    }

    pub fn run_frame(&mut self, state: &MeshVizState) -> Option<SubmittedFrame> {
        if !self.pending {
            self.stats.idle_frames += 1;
            return None;
        }
        self.pending = false;
        self.stats.scheduled_frames += 1;
        let scene = state.build_scene();
        self.stats.builds += 1;
        let frame_id = self.next_frame_id;
        self.next_frame_id += 1;
        self.stats.submissions += 1;
        Some(SubmittedFrame { frame_id, scene })
    }

    pub fn run_frame_with_presenter(
        &mut self,
        state: &MeshVizState,
        presenter: &mut MockPresenter,
    ) -> Option<u64> {
        let frame = self.run_frame(state)?;
        presenter.present_complete(frame.frame_id, frame.scene);
        Some(frame.frame_id)
    }
}

pub fn oracle_checksum(scene: &SceneModel) -> u64 {
    let mut hash = FNV_OFFSET;
    hash ^= u64::from(scene.background.0);
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    for inst in &scene.instructions {
        hash ^= u64::from(inst.role.rank());
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        if let Some(digest) = inst.mask_digest {
            hash ^= digest;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

pub fn point_in_rect(rect: Rectangle, point: Point) -> bool {
    rect.contains(point)
}


// ---------------------------------------------------------------------------
// Quiescence and production presentation lifecycle
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisibilityInputs<'a> {
    pub winid: Option<&'a str>,
    pub wctl: Option<&'a str>,
    pub vdesk: Option<&'a str>,
    pub vdeskmap: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisibilityDecision {
    pub window_id: Option<u32>,
    pub visible: bool,
    pub focused: bool,
    pub active_vdesk: bool,
    pub quiesced: bool,
}

pub fn parse_winid(text: &str) -> Option<u32> {
    let mut words = text.split_whitespace();
    let first = words.next()?;
    if first == "win" {
        words.next()?.parse().ok()
    } else {
        first.parse().ok()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WctlState {
    pub focused: bool,
    pub visible: bool,
}

/// Parse `minx miny maxx maxy current|notcurrent visible|hidden` from
/// `/dev/wctl`; a collapsed rectangle is not visible.
pub fn parse_wctl_state(text: &str) -> Option<WctlState> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    if fields.len() < 6 {
        return None;
    }
    let coords: Vec<i32> = fields[..4].iter().filter_map(|v| v.parse().ok()).collect();
    if coords.len() != 4 {
        return None;
    }
    let rect = Rectangle::from_coords(coords[0], coords[1], coords[2], coords[3]).canon();
    let focused = match fields[4] {
        "current" => true,
        "notcurrent" => false,
        _ => return None,
    };
    let visible_flag = match fields[5] {
        "visible" => true,
        "hidden" => false,
        _ => return None,
    };
    Some(WctlState { focused, visible: visible_flag && !rect.is_empty() })
}

/// Parse `/dev/wsys/vdesk` lines and return the active (`*`) slot id.
pub fn parse_active_vdesk(text: &str) -> Option<u32> {
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(id) = words.next().and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let _kind = words.next()?;
        if words.next() == Some("*") {
            return Some(id);
        }
    }
    None
}

/// Parse `/dev/wsys/vdeskmap` and return `(vdesk_id, focused)` for window id.
pub fn parse_vdesk_map_window(text: &str, window_id: u32) -> Option<(u32, bool)> {
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("win") {
            continue;
        }
        let id = words.next()?.parse::<u32>().ok()?;
        let vdesk_id = words.next()?.parse::<u32>().ok()?;
        let coords: Vec<i32> = words.by_ref().take(4).filter_map(|v| v.parse().ok()).collect();
        if coords.len() != 4 {
            continue;
        }
        let focused = words.next().is_some_and(|v| v == "1");
        if id == window_id {
            return Some((vdesk_id, focused));
        }
    }
    None
}

/// Evaluate actual rio visibility inputs. Missing or malformed window/vdesk
/// state fails closed as quiesced so no probe can leak while hidden.
pub fn evaluate_visibility(inputs: &VisibilityInputs<'_>) -> VisibilityDecision {
    let window_id = inputs.winid.and_then(parse_winid);
    let Some(wctl) = inputs.wctl.and_then(parse_wctl_state) else {
        return VisibilityDecision {
            window_id,
            visible: false,
            focused: false,
            active_vdesk: false,
            quiesced: true,
        };
    };
    let (active_vdesk, focused) =
        match (window_id, inputs.vdesk, inputs.vdeskmap) {
            (Some(id), Some(table), Some(map)) => {
                let active = parse_active_vdesk(table);
                let entry = parse_vdesk_map_window(map, id);
                match (active, entry) {
                    (Some(active), Some((slot, focused))) => (active == slot, focused),
                    _ => (false, false),
                }
            }
            _ => (false, wctl.focused),
        };
    VisibilityDecision {
        window_id,
        visible: wctl.visible,
        focused,
        active_vdesk,
        quiesced: !wctl.visible || !active_vdesk,
    }
}

pub fn read_visibility_decision() -> VisibilityDecision {
    let winid = std::fs::read_to_string("/dev/winid").ok();
    let wctl = std::fs::read_to_string("/dev/wctl").ok();
    let vdesk = std::fs::read_to_string("/dev/wsys/vdesk").ok();
    let vdeskmap = std::fs::read_to_string("/dev/wsys/vdeskmap").ok();
    evaluate_visibility(&VisibilityInputs {
        winid: winid.as_deref(),
        wctl: wctl.as_deref(),
        vdesk: vdesk.as_deref(),
        vdeskmap: vdeskmap.as_deref(),
    })
}

/// One interactive production meshviz session: retained UI state, bounded
/// collector, frame pipeline and active transport. Workers never mutate UI
/// state; collector completions are drained on the UI thread.
pub struct MeshVizApp {
    pub state: MeshVizState,
    pub collector: Collector,
    pub transport: Box<dyn ProbeTransport>,
    pub pipeline: FramePipeline,
    pub quiesced: bool,
    pub frames_presented: u64,
    pub last_frame_sequence: Option<u64>,
    last_samples_len: usize,
}

impl MeshVizApp {
    pub fn new(
        state: MeshVizState,
        collector: Collector,
        transport: Box<dyn ProbeTransport>,
    ) -> Self {
        let mut pipeline = FramePipeline::new();
        pipeline.request_frame();
        Self {
            state,
            collector,
            transport,
            pipeline,
            quiesced: false,
            frames_presented: 0,
            last_frame_sequence: None,
            last_samples_len: 0,
        }
    }

    pub fn fixture(state: MeshVizState) -> Self {
        Self::new(
            state,
            Collector::new(),
            Box::new(crate::collector::FixtureTransport::new()),
        )
    }

    pub fn request_frame(&mut self) {
        self.pipeline.request_frame();
    }

    /// Apply actual window/vdesk visibility to the collector. Transitions
    /// cancel in-flight work through the active transport and suppress timers
    /// and retransmissions; resuming resets the budget refill timestamp.
    pub fn apply_visibility(
        &mut self,
        decision: VisibilityDecision,
        now_ms: u64,
    ) -> bool {
        let changed = self.quiesced != decision.quiesced;
        if changed {
            self.collector
                .set_quiesced(self.transport.as_mut(), now_ms, decision.quiesced);
            self.quiesced = decision.quiesced;
        }
        changed
    }

    pub fn add_peer(&mut self, target: PeerTarget, now_ms: u64) -> Result<(), crate::collector::CollectorError> {
        self.collector.add_peer(target, now_ms)?;
        self.pipeline.request_frame();
        Ok(())
    }

    pub fn submit_probe(
        &self,
        target: PeerTarget,
        generation: u64,
        offset: u64,
        count: u32,
        deadline_ms: u64,
    ) -> ProbeRequest {
        ProbeRequest {
            format: target.format,
            target,
            generation,
            offset,
            count,
            deadline_ms,
        }
    }

    /// Advance the collector without blocking the UI thread. One bounded
    /// completion per pass updates retained graph state on this thread only.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        self.collector.schedule_due(now_ms);
        self.collector
            .dispatch_queued(self.transport.as_mut(), now_ms);
        self.collector
            .poll_in_flight(self.transport.as_mut(), now_ms);
        let mut graph_changed = false;
        while let Some(completion) = self.collector.pop_completion() {
            if matches!(completion.result, CollectorOutcome::SnapshotComplete { .. }) {
                self.sync_from_collector();
                graph_changed = true;
            }
        }
        if self.collector.samples_len() != self.last_samples_len {
            self.sync_from_collector();
            graph_changed = true;
        }
        if graph_changed {
            self.pipeline.request_frame();
        }
        graph_changed
    }

    fn sync_from_collector(&mut self) {
        let local = self.state.graph.local_node;
        let previous_nodes = self.state.graph.nodes.clone();
        let mut graph = GraphModel::new(local);
        for (id, node) in previous_nodes {
            if local == Some(id) || !node.is_local {
                graph.add_node(id, node.label);
            }
        }
        for sample in self.collector.samples().values() {
            graph.insert_edge(sample.sample.clone());
        }
        self.state.graph = graph;
        self.state.sync_layout();
        let selected = self.state.selected_edge;
        self.state.select_edge(selected);
        self.last_samples_len = self.collector.samples_len();
    }

    pub fn handle_click(&mut self, x: i32, y: i32) -> bool {
        let picked = self.state.hit_test_edge(x, y);
        if picked == self.state.selected_edge {
            return false;
        }
        self.state.select_edge(picked);
        self.pipeline.request_frame();
        true
    }

    /// Handle a key rune; returns true when the application should exit.
    pub fn handle_key(&mut self, rune: char) -> bool {
        match rune {
            'q' | 'Q' | '\u{03}' | '\u{04}' => true,
            '\u{1b}' => {
                if self.state.selected_edge.is_some() {
                    self.state.clear_selection();
                    self.pipeline.request_frame();
                }
                false
            }
            'r' | 'R' => {
                self.pipeline.request_frame();
                false
            }
            _ => false,
        }
    }

    pub fn resize(&mut self, viewport: Rectangle) {
        self.state.set_viewport(viewport);
        self.pipeline.request_frame();
    }

    /// Run one scheduled complete frame: begin ticket, layout, prepaint, and
    /// exactly one `R9Window::draw_frame` call; idle calls do nothing.
    pub fn render_frame(
        &mut self,
        window: &R9Window,
        painter: &TextPainter,
    ) -> Result<Option<PresentedFrame>, r9_gpui::FramePipelineError> {
        if !self.pipeline.has_pending() {
            return Ok(None);
        }
        let Some(ticket) = self.pipeline.begin_frame() else {
            return Ok(None);
        };
        let layout = self.state.layout_frame(self.state.viewport);
        self.pipeline.layout(ticket, layout)?;
        let frame: PrepaintFrame = self.pipeline.prepaint(ticket, Some(painter))?;
        let presented = self.pipeline.paint_with(ticket, &frame, |frame| {
            window.draw_frame(frame)
        })?;
        self.frames_presented = self.frames_presented.saturating_add(1);
        self.last_frame_sequence = Some(ticket.sequence);
        Ok(Some(presented))
    }
}
