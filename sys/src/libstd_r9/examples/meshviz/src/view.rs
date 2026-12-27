#![forbid(unsafe_code)]

//! Retained meshviz UI state, complete-scene model, inspector, and scheduler.

use r9_draw::{Color, Point, Rectangle};
use r9_gpui::{
    AtlasKind, AtlasRect, AtlasTile, MonochromeSprite, Quad,
    Scene as GpuiScene, ScenePrimitive,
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

#[derive(Clone, Debug)]
pub struct MeshVizState {
    pub graph: GraphModel,
    pub layout: GraphLayout,
    pub selected_edge: Option<EdgeKey>,
    pub viewport: Rectangle,
}

impl MeshVizState {
    pub fn new(graph: GraphModel, viewport: Rectangle) -> Self {
        let mut state = Self {
            graph,
            layout: GraphLayout::new(),
            selected_edge: None,
            viewport: viewport.canonical(),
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

    pub fn coverage_plan_for(&self, viewport: Rectangle) -> (ChromeGeometry, GraphCoveragePlan) {
        let geometry = chrome_geometry(viewport);
        let snapshot = self.layout_snapshot_for(geometry.canvas);
        let mut curves = Vec::with_capacity(snapshot.edges.len());
        for (key, edge) in &snapshot.edges {
            let (halo, core_radius_px, halo_radius_px) = self
                .graph
                .edge(key)
                .map_or((false, 2, 7), |sample| (sample.halo_active(), 2, 7));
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
        let plan = build_coverage_plan(&curves, &nodes, geometry.canvas);
        (geometry, plan)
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
        let (_, plan) = self.coverage_plan_for(viewport);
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
