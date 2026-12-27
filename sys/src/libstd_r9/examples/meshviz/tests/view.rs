use std::collections::BTreeSet;

use meshviz::layout::{
    mask_digest, EdgeKey, EdgeSample, GraphModel, ReconstructionProvenance,
    EDGE_FLAG_DEGRADED, EDGE_FLAG_RBAC_SHAPING,
};
use meshviz::view::{
    chrome_geometry, format_fp10, inspector_lines, reconstruct_inspector, MeshVizState,
    MockPresenter, PrimitiveRole, SceneScheduler, COLOR_BACKGROUND, COLOR_CORE_HEALTHY,
    COLOR_DEGRADED_AMBER, COLOR_HALO_VIOLET,
};
use r9_draw::Rectangle;

fn viewport() -> Rectangle {
    Rectangle::from_coords(0, 0, 960, 600)
}

fn sample(reporter: u32, conv: u32, a: u32, b: u32) -> EdgeSample {
    EdgeSample::fixture(reporter, conv, a, b)
}

fn test_graph() -> (GraphModel, EdgeKey, EdgeKey, EdgeKey, EdgeKey) {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "alpha");
    graph.add_node(3, "beta");
    graph.add_node(4, "gamma");

    let healthy = sample(1, 1, 1, 2);
    let healthy_key = graph.insert_edge(healthy);

    let mut shaping = sample(1, 2, 1, 3);
    shaping.srtt_us = 400;
    shaping.min_rtt_us = 390;
    shaping.rttvar_us = 20;
    shaping.feedback_scale_q8 = 191;
    shaping.flags = EDGE_FLAG_RBAC_SHAPING;
    let shaping_key = graph.insert_edge(shaping);

    let mut degraded = sample(1, 3, 1, 4);
    degraded.srtt_us = 400;
    degraded.min_rtt_us = 390;
    degraded.rttvar_us = 20;
    degraded.feedback_scale_q8 = 128;
    degraded.flags = EDGE_FLAG_RBAC_SHAPING | EDGE_FLAG_DEGRADED;
    let degraded_key = graph.insert_edge(degraded);

    let mut heavy = sample(2, 1, 2, 3);
    heavy.srtt_us = 400;
    heavy.min_rtt_us = 390;
    heavy.rttvar_us = 20;
    heavy.prev_drop_count = Some(2);
    heavy.drop_count = 3;
    heavy.feedback_scale_q8 = 38;
    heavy.flags = EDGE_FLAG_RBAC_SHAPING;
    heavy.policy_seq = 44;
    let heavy_key = graph.insert_edge(heavy);

    (graph, healthy_key, shaping_key, degraded_key, heavy_key)
}

fn scene_text_contains(scene: &meshviz::view::SceneModel, needle: &str) -> bool {
    scene.texts().iter().any(|text| text.contains(needle))
}

#[test]
fn scene_has_complete_deterministic_order_clips_and_masks() {
    let (graph, healthy_key, shaping_key, degraded_key, heavy_key) = test_graph();
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(heavy_key));

    let scene = state.build_scene();
    let scene_again = state.build_scene();
    assert_eq!(scene, scene_again);
    assert_eq!(state.render_model(), scene);
    assert_eq!(scene.screen, viewport());
    assert_eq!(scene.background, COLOR_BACKGROUND);
    assert_eq!(scene.instructions[0].role, PrimitiveRole::Background);
    assert_eq!(scene.instructions[0].color, COLOR_BACKGROUND);
    assert!(scene.is_ordered());

    let roles = scene.roles();
    for required in [
        PrimitiveRole::Background,
        PrimitiveRole::Panel,
        PrimitiveRole::Chrome,
        PrimitiveRole::ShapingHalo,
        PrimitiveRole::EdgeCore,
        PrimitiveRole::NodeMask,
        PrimitiveRole::NodeLabel,
        PrimitiveRole::InspectorSelection,
        PrimitiveRole::InspectorText,
    ] {
        assert!(roles.contains(&required), "missing role {required:?}");
    }

    let geometry = chrome_geometry(viewport());
    let halo_keys: BTreeSet<EdgeKey> = scene
        .instructions_of_role(PrimitiveRole::ShapingHalo)
        .iter()
        .filter_map(|inst| match inst.tile {
            Some(meshviz::layout::TileKey {
                owner: meshviz::layout::TileOwner::Edge(key), ..
            }) => Some(key),
            _ => None,
        })
        .collect();
    assert!(halo_keys.contains(&shaping_key));
    assert!(halo_keys.contains(&heavy_key));
    assert!(!halo_keys.contains(&healthy_key));
    assert!(!halo_keys.contains(&degraded_key));

    let core_keys: BTreeSet<EdgeKey> = scene
        .instructions_of_role(PrimitiveRole::EdgeCore)
        .iter()
        .filter_map(|inst| match inst.tile {
            Some(meshviz::layout::TileKey {
                owner: meshviz::layout::TileOwner::Edge(key), ..
            }) => Some(key),
            _ => None,
        })
        .collect();
    assert_eq!(core_keys.len(), 4);
    assert!(core_keys.contains(&healthy_key));
    assert!(core_keys.contains(&shaping_key));
    assert!(core_keys.contains(&degraded_key));
    assert!(core_keys.contains(&heavy_key));

    for inst in &scene.instructions {
        assert!(!inst.bounds.is_empty(), "empty bounds for {:?}", inst.role);
        assert!(
            inst.clip.contains_rect(inst.bounds),
            "bounds {:?} outside clip {:?} for {:?}",
            inst.bounds,
            inst.clip,
            inst.role
        );
        match inst.role {
            PrimitiveRole::Background | PrimitiveRole::Panel => {
                assert_eq!(inst.clip, geometry.screen);
            }
            PrimitiveRole::Chrome => {
                assert!(
                    inst.clip == geometry.screen || inst.clip == geometry.inspector,
                    "unexpected chrome clip {:?}",
                    inst.clip
                );
                assert!(geometry.screen.contains_rect(inst.bounds));
            }
            PrimitiveRole::ShapingHalo
            | PrimitiveRole::EdgeCore
            | PrimitiveRole::NodeMask
            | PrimitiveRole::NodeLabel => {
                assert_eq!(inst.clip, geometry.canvas);
                assert!(geometry.canvas.contains_rect(inst.bounds));
            }
            PrimitiveRole::InspectorSelection | PrimitiveRole::InspectorText => {
                assert_eq!(inst.clip, geometry.inspector);
                assert!(geometry.inspector.contains_rect(inst.bounds));
            }
        }
        match inst.role {
            PrimitiveRole::ShapingHalo
            | PrimitiveRole::EdgeCore
            | PrimitiveRole::NodeMask => {
                let tile = inst.tile.expect("graph mask tile key");
                let size = inst.tile_size.expect("graph mask tile size");
                let digest = inst.mask_digest.expect("graph mask digest");
                assert!(size.0 > 0 && size.1 > 0);
                assert!(size.0 <= 64 && size.1 <= 64);
                assert_eq!(
                    inst.mask.len(),
                    usize::from(size.0) * usize::from(size.1)
                );
                assert_eq!(digest, mask_digest(size.0, size.1, &inst.mask));
                assert!(inst.text.is_none());
                match tile.kind {
                    meshviz::layout::TileKind::ShapingHalo => {
                        assert_eq!(inst.role, PrimitiveRole::ShapingHalo);
                        assert_eq!(inst.color, COLOR_HALO_VIOLET);
                    }
                    meshviz::layout::TileKind::EdgeCore => {
                        assert_eq!(inst.role, PrimitiveRole::EdgeCore);
                    }
                    meshviz::layout::TileKind::NodeMask => {
                        assert_eq!(inst.role, PrimitiveRole::NodeMask);
                    }
                }
            }
            _ => {
                assert!(inst.tile.is_none());
                assert!(inst.mask_digest.is_none());
                assert!(inst.mask.is_empty());
            }
        }
    }

    for inst in scene.instructions_of_role(PrimitiveRole::EdgeCore) {
        if let Some(meshviz::layout::TileKey {
            owner: meshviz::layout::TileOwner::Edge(key), ..
        }) = inst.tile
        {
            if key == degraded_key {
                assert_eq!(inst.color, COLOR_DEGRADED_AMBER);
            }
            if key == healthy_key {
                assert_eq!(inst.color, COLOR_CORE_HEALTHY);
            }
        }
    }

    let gpui_scene = scene.to_gpui_scene();
    assert_eq!(gpui_scene.background, COLOR_BACKGROUND);
    assert!(!gpui_scene.primitives().is_empty());
    let non_visual_text = scene
        .instructions
        .iter()
        .filter(|inst| {
            matches!(inst.role, PrimitiveRole::NodeLabel | PrimitiveRole::InspectorText)
        })
        .count();
    assert_eq!(
        gpui_scene.primitives().len(),
        scene.instructions.len() - 1 - non_visual_text
    );
}

#[test]
fn empty_graph_retains_chrome_and_emits_no_graph_primitives() {
    let state = MeshVizState::empty(viewport());
    let scene = state.build_scene();
    assert_eq!(scene.background, COLOR_BACKGROUND);
    assert!(scene.has_role(PrimitiveRole::Background));
    assert!(scene.has_role(PrimitiveRole::Panel));
    assert!(scene.has_role(PrimitiveRole::Chrome));
    for role in [
        PrimitiveRole::ShapingHalo,
        PrimitiveRole::EdgeCore,
        PrimitiveRole::NodeMask,
        PrimitiveRole::NodeLabel,
        PrimitiveRole::InspectorSelection,
        PrimitiveRole::InspectorText,
    ] {
        assert!(!scene.has_role(role), "empty graph must not emit {role:?}");
    }
    assert!(scene.instructions.iter().all(|inst| inst.tile.is_none()));
    assert!(scene.texts().contains(&"Inspector"));
    assert!(scene.is_ordered());
}

#[test]
fn degraded_precedence_and_state_clearing_remove_primitives_next_build() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "alpha");
    let mut edge = sample(1, 1, 1, 2);
    edge.feedback_scale_q8 = 255;
    edge.flags = EDGE_FLAG_RBAC_SHAPING;
    let key = graph.insert_edge(edge);
    let mut state = MeshVizState::new(graph, viewport());

    let halo_present = |state: &MeshVizState| {
        state.build_scene().has_role(PrimitiveRole::ShapingHalo)
    };
    let core_color = |state: &MeshVizState| {
        state
            .build_scene()
            .instructions_of_role(PrimitiveRole::EdgeCore)
            .first()
            .map(|inst| inst.color)
    };

    assert!(halo_present(&state));
    assert_eq!(core_color(&state), Some(COLOR_CORE_HEALTHY));

    assert!(state.set_edge_degraded(&key, true));
    let scene = state.build_scene();
    assert!(!scene.has_role(PrimitiveRole::ShapingHalo));
    assert_eq!(core_color(&state), Some(COLOR_DEGRADED_AMBER));

    assert!(state.clear_degraded(&key));
    assert!(halo_present(&state));
    assert_eq!(core_color(&state), Some(COLOR_CORE_HEALTHY));

    assert!(state.clear_shaping(&key));
    assert!(!halo_present(&state));
    assert_eq!(state.graph.edge(&key).unwrap().feedback_scale_q8, 255);

    assert!(state.set_edge_shaping(&key, true));
    assert!(halo_present(&state));
    assert!(state.clear_shaping(&key));
    assert!(!halo_present(&state));

    let mut q8_graph = GraphModel::new(Some(1));
    q8_graph.add_node(2, "alpha");
    let mut q8_edge = sample(1, 1, 1, 2);
    q8_edge.feedback_scale_q8 = 254;
    q8_edge.flags = 0;
    let q8_key = q8_graph.insert_edge(q8_edge);
    let mut q8_state = MeshVizState::new(q8_graph, viewport());
    assert!(q8_state.build_scene().has_role(PrimitiveRole::ShapingHalo));
    assert!(q8_state.clear_shaping(&q8_key));
    assert!(!q8_state.build_scene().has_role(PrimitiveRole::ShapingHalo));
}

#[test]
fn inspector_shows_heavy_feedback_values_and_provenance() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "alpha");
    let mut edge = sample(1, 1, 1, 2);
    edge.srtt_us = 400;
    edge.min_rtt_us = 390;
    edge.rttvar_us = 20;
    edge.prev_drop_count = Some(2);
    edge.drop_count = 3;
    edge.feedback_scale_q8 = 38;
    edge.flags = EDGE_FLAG_RBAC_SHAPING;
    edge.policy_seq = 44;
    let key = graph.insert_edge(edge);
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(key));

    let data = state.selected_inspector().expect("selected inspector");
    assert_eq!(
        data.regime,
        meshviz::view::CongestionRegime::HeavyCongestion
    );
    assert_eq!(data.base_fp10, [1024, 665, 256, 51]);
    assert_eq!(data.elastic_fp10, [1024, 665, 256, 51]);
    assert_eq!(data.member_metadata_fp10, 1024);
    assert!(data.heavy_congestion);
    assert!(data.anon_bulk_gated);
    assert_eq!(data.policy_seq, 44);
    assert_eq!(data.wire_feedback_scale_q8, 38);
    assert_eq!(data.provenance, ReconstructionProvenance::ConservativeAnchor);

    let scene = state.build_scene();
    assert_eq!(
        scene.instructions_of_role(PrimitiveRole::InspectorSelection).len(),
        1
    );
    assert!(scene.has_role(PrimitiveRole::InspectorText));
    for expected in [
        "Regime: HeavyCongestion",
        "Critical: 1.00x",
        "Member: 0.65x",
        "Roads: 0.25x",
        "Anon: 0.05x",
        "Member metadata immunity: 1.00x meta",
        "Member heavy: 0.65x bulk / 1.00x meta",
        "Anon bulk gating: DenyBulkOnCongestion",
        "Policy seq: 44",
        "Q8 anchor: 38/255",
        "Provenance: ConservativeAnchor",
    ] {
        assert!(
            scene_text_contains(&scene, expected),
            "inspector missing {expected:?}"
        );
    }

    state.clear_selection();
    let cleared = state.build_scene();
    assert!(!cleared.has_role(PrimitiveRole::InspectorSelection));
    assert!(!cleared.has_role(PrimitiveRole::InspectorText));
    assert!(cleared.texts().contains(&"Inspector"));
}

#[test]
fn inspector_shows_elastic_ceilings_and_contextual_lines() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "alpha");
    let mut edge = sample(1, 1, 1, 2);
    edge.srtt_us = 400;
    edge.min_rtt_us = 390;
    edge.rttvar_us = 20;
    edge.prev_drop_count = Some(0);
    edge.drop_count = 0;
    edge.policy_seq = 7;
    edge.feedback_scale_q8 = 255;
    edge.flags = 0;
    let key = graph.insert_edge(edge);
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(key));

    let data = state.selected_inspector().unwrap();
    assert_eq!(data.regime, meshviz::view::CongestionRegime::ElasticHeadroom);
    assert_eq!(data.base_fp10, [1024, 1024, 1024, 1024]);
    assert_eq!(data.elastic_fp10, [1024, 2048, 1536, 1024]);
    assert_eq!(format_fp10(data.elastic_fp10[1]), "2.00x");
    assert_eq!(format_fp10(data.elastic_fp10[2]), "1.50x");

    let scene = state.build_scene();
    for expected in [
        "Regime: ElasticHeadroom",
        "Critical: 1.00x",
        "Member: 1.00x",
        "Roads: 1.00x",
        "Anon: 1.00x",
        "Elastic Member ceiling: 2.00x",
        "Elastic Roads ceiling: 1.50x",
        "Member metadata immunity: 1.00x meta",
        "Anon bulk gating: Allowed",
        "Policy seq: 7",
        "Q8 anchor: 255/255",
        "Provenance: ConservativeAnchor",
    ] {
        assert!(
            scene_text_contains(&scene, expected),
            "elastic inspector missing {expected:?}"
        );
    }
    assert!(!scene_text_contains(&scene, "Member heavy"));
}

#[test]
fn inspector_provenance_and_cold_anchor_cases_are_explicit() {
    let base = sample(1, 1, 1, 2);

    let mut unknown = base.clone();
    unknown.prev_drop_count = None;
    let data = reconstruct_inspector(&unknown);
    assert_eq!(data.provenance, ReconstructionProvenance::UnknownDrops);
    assert!(inspector_lines(&data)
        .iter()
        .any(|line| line == "Provenance: UnknownDrops"));

    let mut cold = base.clone();
    cold.srtt_us = 0;
    cold.prev_drop_count = Some(0);
    cold.drop_count = 0;
    let data = reconstruct_inspector(&cold);
    assert_eq!(data.regime, meshviz::view::CongestionRegime::Nominal);
    assert_eq!(data.base_fp10, [1024, 1024, 1024, 1024]);
    assert_eq!(data.provenance, ReconstructionProvenance::ColdAnchored);
    assert!(inspector_lines(&data)
        .iter()
        .any(|line| line == "Provenance: ColdAnchored"));

    let mut stale = base.clone();
    stale.stale = true;
    assert_eq!(
        reconstruct_inspector(&stale).provenance,
        ReconstructionProvenance::Stale
    );

    let mut synchronized = base.clone();
    synchronized.provenance_override = Some(ReconstructionProvenance::Synchronized);
    assert_eq!(
        reconstruct_inspector(&synchronized).provenance,
        ReconstructionProvenance::Synchronized
    );

    let mut cold_heavy = base.clone();
    cold_heavy.srtt_us = 0;
    cold_heavy.prev_drop_count = Some(0);
    cold_heavy.drop_count = 0;
    cold_heavy.feedback_scale_q8 = 13;
    cold_heavy.flags = EDGE_FLAG_RBAC_SHAPING;
    let data = reconstruct_inspector(&cold_heavy);
    assert_eq!(data.regime, meshviz::view::CongestionRegime::HeavyCongestion);
    assert_eq!(data.base_fp10, [1024, 665, 256, 51]);
    assert!(data.anon_bulk_gated);
}

#[test]
fn removal_and_clear_graph_remove_stale_selection_primitives_and_coords() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "alpha");
    graph.add_node(3, "beta");
    let key_a = graph.insert_edge(sample(1, 1, 1, 2));
    let key_b = graph.insert_edge(sample(2, 1, 2, 3));
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(key_a));
    assert!(state.build_scene().has_role(PrimitiveRole::InspectorSelection));

    assert!(state.remove_edge(&key_a));
    assert_eq_none_selection(&state);
    let scene = state.build_scene();
    assert!(!scene.has_role(PrimitiveRole::InspectorSelection));
    assert!(!scene.has_role(PrimitiveRole::InspectorText));
    assert_no_edge_tiles(&scene, key_a);
    assert_edge_tiles_exist(&scene, key_b);

    state.select_edge(Some(key_b));
    assert!(state.remove_node(2));
    assert_eq!(state.selected_edge, None);
    assert!(!state.layout.coords.contains_key(&2));
    assert!(!state.graph.edges.contains_key(&key_b));
    let scene = state.build_scene();
    assert!(!scene.has_role(PrimitiveRole::EdgeCore));
    assert!(!scene.texts().contains(&"alpha"));
    assert!(scene.texts().contains(&"node-1"));

    state.clear_graph();
    assert!(state.graph.is_empty());
    assert!(state.layout.coords.is_empty());
    let empty = state.build_scene();
    assert!(!empty.has_role(PrimitiveRole::EdgeCore));
    assert!(!empty.has_role(PrimitiveRole::NodeMask));
    assert!(!empty.has_role(PrimitiveRole::NodeLabel));
}

fn assert_eq_none_selection(state: &MeshVizState) {
    assert_eq!(state.selected_edge, None);
}

fn assert_no_edge_tiles(scene: &meshviz::view::SceneModel, edge_key: EdgeKey) {
    for inst in scene.instructions.iter().filter(|inst| inst.tile.is_some()) {
        if let Some(meshviz::layout::TileKey {
            owner: meshviz::layout::TileOwner::Edge(key), ..
        }) = inst.tile
        {
            assert_ne_key(key, edge_key);
        }
    }
}

fn assert_ne_key(left: EdgeKey, right: EdgeKey) {
    assert_ne!(left, right);
}

fn assert_edge_tiles_exist(scene: &meshviz::view::SceneModel, edge_key: EdgeKey) {
    let exists = scene.instructions.iter().any(|inst| {
        matches!(
            inst.tile,
            Some(meshviz::layout::TileKey {
                owner: meshviz::layout::TileOwner::Edge(key), ..
            }) if key == edge_key
        )
    });
    assert!(exists, "expected tiles for {edge_key:?}");
}

#[test]
fn replace_reporter_table_clears_removed_selection_and_old_primitives() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "alpha");
    graph.add_node(3, "beta");
    let old_key = graph.insert_edge(sample(1, 1, 1, 2));
    let other_key = graph.insert_edge(sample(2, 1, 2, 3));
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(old_key));
    assert!(state.build_scene().has_role(PrimitiveRole::InspectorSelection));

    let removed = state.replace_reporter_table(1, [sample(1, 2, 1, 3)]);
    assert_eq!(removed, 1);
    assert_eq!(state.selected_edge, None);
    let new_key = EdgeKey::new(1, 2, 1, 3);
    assert!(!state.graph.edges.contains_key(&old_key));
    assert!(state.graph.edges.contains_key(&new_key));
    assert!(state.graph.edges.contains_key(&other_key));
    let scene = state.build_scene();
    assert!(!scene.has_role(PrimitiveRole::InspectorSelection));
    assert_no_edge_tiles(&scene, old_key);
    assert_edge_tiles_exist(&scene, new_key);
    assert_edge_tiles_exist(&scene, other_key);
}

#[test]
fn resize_updates_screen_geometry_and_keeps_retained_state() {
    let (graph, healthy_key, _, _, _) = test_graph();
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(healthy_key));
    let coords_before = state.layout.coords.clone();
    let before = state.build_scene();

    let resized = Rectangle::from_coords(0, 0, 640, 420);
    state.set_viewport(resized);
    let after = state.build_scene();
    assert_eq!(after.screen, resized);
    assert_eq!(state.layout.coords, coords_before);
    assert_ne!(before.screen, after.screen);
    let geometry = chrome_geometry(resized);
    for inst in &after.instructions {
        assert!(resized.contains_rect(inst.clip));
        match inst.role {
            PrimitiveRole::ShapingHalo
            | PrimitiveRole::EdgeCore
            | PrimitiveRole::NodeMask
            | PrimitiveRole::NodeLabel => assert_eq!(inst.clip, geometry.canvas),
            PrimitiveRole::InspectorSelection | PrimitiveRole::InspectorText => {
                assert_eq!(inst.clip, geometry.inspector)
            }
            PrimitiveRole::Panel | PrimitiveRole::Background => assert_eq!(inst.clip, resized),
            PrimitiveRole::Chrome => {
                assert!(inst.clip == resized || inst.clip == geometry.inspector)
            }
        }
    }
}

#[test]
fn idle_frames_do_no_work_and_scheduled_frames_submit_one_complete_scene() {
    let (graph, _, shaping_key, _, _) = test_graph();
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(shaping_key));

    let mut scheduler = SceneScheduler::new();
    let mut presenter = MockPresenter::new();

    assert_eq!(
        scheduler.run_frame_with_presenter(&state, &mut presenter),
        None
    );
    assert_eq!(scheduler.stats.idle_frames, 1);
    assert_eq!(scheduler.stats.builds, 0);
    assert_eq!(scheduler.stats.submissions, 0);
    assert_eq!(scheduler.stats.scheduled_frames, 0);
    assert_eq!(presenter.present_count, 0);
    assert!(presenter.frames.is_empty());

    scheduler.request_frame();
    assert!(scheduler.is_pending());
    let frame_id = scheduler
        .run_frame_with_presenter(&state, &mut presenter)
        .expect("scheduled frame");
    assert_eq!(frame_id, 1);
    assert!(!scheduler.is_pending());
    assert_eq!(scheduler.stats.requested, 1);
    assert_eq!(scheduler.stats.scheduled_frames, 1);
    assert_eq!(scheduler.stats.builds, 1);
    assert_eq!(scheduler.stats.submissions, 1);
    assert_eq!(presenter.present_count, 1);
    assert_eq!(presenter.last_frame_id, Some(1));
    assert_eq!(presenter.frames.len(), 1);
    let presented = &presenter.frames[0];
    assert_eq!(presented, &state.build_scene());
    assert!(presented.is_ordered());
    assert!(presented.has_role(PrimitiveRole::Background));
    assert_eq!(presented.instructions[0].role, PrimitiveRole::Background);
    assert!(presented.has_role(PrimitiveRole::EdgeCore));
    assert!(presented.has_role(PrimitiveRole::InspectorSelection));

    assert_eq!(
        scheduler.run_frame_with_presenter(&state, &mut presenter),
        None
    );
    assert_eq!(scheduler.stats.idle_frames, 2);
    assert_eq!(scheduler.stats.builds, 1);
    assert_eq!(scheduler.stats.submissions, 1);
    assert_eq!(presenter.present_count, 1);
    assert_eq!(presenter.frames.len(), 1);

    scheduler.request_frame();
    scheduler.request_frame();
    let second = scheduler
        .run_frame_with_presenter(&state, &mut presenter)
        .expect("coalesced scheduled frame");
    assert_eq!(second, 2);
    assert_eq!(scheduler.stats.builds, 2);
    assert_eq!(scheduler.stats.submissions, 2);
    assert_eq!(presenter.present_count, 2);
    assert_eq!(presenter.frames.len(), 2);
    assert!(presenter.frames[1].is_ordered());
}

#[test]
fn independent_identical_retained_state_builds_identical_complete_scene() {
    let build = || {
        let mut state = MeshVizState::new(GraphModel::new(Some(1)), viewport());
        state.add_node(2, "alpha");
        state.add_node(3, "beta");
        let mut first = sample(1, 1, 1, 2);
        first.feedback_scale_q8 = 191;
        first.flags = EDGE_FLAG_RBAC_SHAPING;
        let key_a = state.insert_edge(first);
        let mut second = sample(1, 2, 1, 3);
        second.prev_drop_count = Some(1);
        second.drop_count = 2;
        second.policy_seq = 99;
        let key_b = state.insert_edge(second);
        state.select_edge(Some(key_b));
        assert_ne!(key_a, key_b);
        state
    };
    let state_a = build();
    let state_b = build();
    assert_eq!(state_a.layout.coords, state_b.layout.coords);
    let scene_a = state_a.build_scene();
    let scene_b = state_b.render_model();
    assert_eq!(scene_a, scene_b);
    assert_eq!(scene_a.oracle_digest(), scene_b.oracle_digest());
    assert_eq!(scene_a.oracle_summary(), scene_b.oracle_summary());
    assert_eq!(scene_a.oracle_summary(), scene_a.to_string());

    let cloned = state_a.clone();
    assert_eq!(cloned.build_scene_for(viewport()), scene_a);
    let scratch_same_retained = {
        let mut copy = state_a.clone();
        copy.set_viewport(viewport());
        copy.build_scene()
    };
    assert_eq!(scratch_same_retained, scene_a);
}
