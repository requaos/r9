#![forbid(unsafe_code)]

use meshviz::layout::{
    mask_digest, AtlasInsertError, CoverageAtlas, GeneratedTile, TileKey, TileKind, TileOwner,
    ATLAS_MAX_BYTES, MAX_TILE_DIM,
};
use meshviz::view::{
    MeshVizState, MockPresenter, PrimitiveRole, SceneScheduler, COLOR_HALO_VIOLET,
};
use r9_draw::Rectangle;

fn viewport() -> Rectangle {
    Rectangle::from_coords(0, 0, 960, 600)
}

fn fixture_state() -> MeshVizState {
    use meshviz::layout::{EdgeSample, GraphModel, EDGE_FLAG_DEGRADED, EDGE_FLAG_RBAC_SHAPING};

    let mut graph = GraphModel::new(Some(1));
    graph.add_node(1, "local");
    graph.add_node(2, "alpha");
    graph.add_node(3, "beta");
    graph.add_node(4, "gamma");

    let mut healthy = EdgeSample::fixture(1, 1, 1, 2);
    healthy.srtt_us = 400;
    healthy.min_rtt_us = 390;
    healthy.policy_seq = 42;
    graph.insert_edge(healthy);

    let mut shaping = EdgeSample::fixture(1, 2, 1, 3);
    shaping.srtt_us = 500;
    shaping.min_rtt_us = 390;
    shaping.rttvar_us = 40;
    shaping.feedback_scale_q8 = 191;
    shaping.flags = EDGE_FLAG_RBAC_SHAPING;
    shaping.policy_seq = 42;
    graph.insert_edge(shaping);

    let mut degraded = EdgeSample::fixture(1, 3, 1, 4);
    degraded.srtt_us = 900;
    degraded.min_rtt_us = 390;
    degraded.feedback_scale_q8 = 128;
    degraded.flags = EDGE_FLAG_RBAC_SHAPING | EDGE_FLAG_DEGRADED;
    degraded.policy_seq = 43;
    graph.insert_edge(degraded);

    let mut heavy = EdgeSample::fixture(2, 1, 2, 3);
    heavy.srtt_us = 780;
    heavy.min_rtt_us = 390;
    heavy.rttvar_us = 20;
    heavy.prev_drop_count = Some(2);
    heavy.drop_count = 3;
    heavy.feedback_scale_q8 = 38;
    heavy.flags = EDGE_FLAG_RBAC_SHAPING;
    heavy.policy_seq = 44;
    let heavy_key = graph.insert_edge(heavy);

    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(heavy_key));
    state
}

#[test]
fn complete_fixture_scene_is_deterministic_ordered_and_presented_once() {
    let state = fixture_state();
    let (geometry, plan) = state.coverage_plan_for(viewport());
    // A second state: the same state would answer from its cached plan.
    let (_, plan_again) = fixture_state().coverage_plan_for(viewport());
    assert_eq!(plan, plan_again, "coverage plan must be deterministic");
    assert!(!plan.tiles.is_empty());
    assert!(plan.tiles.len() <= meshviz::layout::MAX_TILES_PER_GRAPH);

    let scene = state.build_scene();
    let scene_again = fixture_state().build_scene();
    assert_eq!(scene, scene_again, "complete scene must be deterministic");
    assert_eq!(scene.oracle_digest(), scene_again.oracle_digest());
    assert!(scene.is_ordered());
    for role in [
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
        assert!(scene.has_role(role), "complete scene missing {role:?}");
    }

    // Every coverage tile is emitted exactly once with the planned pixels.
    let mut emitted_tiles = 0usize;
    for inst in &scene.instructions {
        let Some(key) = inst.tile else { continue };
        let planned = plan.tiles.iter().find(|tile| tile.key == key).expect("tile in plan");
        assert_eq!(inst.mask_digest, Some(planned.digest));
        assert_eq!(inst.mask, planned.mask);
        assert_eq!(inst.tile_size, Some((planned.width, planned.height)));
        assert_eq!(inst.bounds, planned.bounds);
        assert_eq!(inst.clip, geometry.canvas);
        if inst.role == PrimitiveRole::ShapingHalo {
            assert_eq!(inst.color, COLOR_HALO_VIOLET);
        }
        emitted_tiles += 1;
    }
    assert_eq!(emitted_tiles, plan.tiles.len(), "no tile may be dropped from the complete frame");

    let mut scheduler = SceneScheduler::new();
    let mut presenter = MockPresenter::new();
    scheduler.request_frame();
    let frame_id = scheduler
        .run_frame_with_presenter(&state, &mut presenter)
        .expect("scheduled frame");
    assert_eq!(presenter.present_count, 1);
    assert_eq!(presenter.frames.len(), 1);
    assert_eq!(presenter.last_frame_id, Some(frame_id));
    assert_eq!(presenter.frames[0], scene, "presented frame is the complete scene");
    assert_eq!(scheduler.stats.builds, 1);

    assert!(scheduler.run_frame_with_presenter(&state, &mut presenter).is_none());
    assert_eq!(presenter.present_count, 1, "idle frame must not present");
    assert_eq!(presenter.frames.len(), 1);
    assert_eq!(scheduler.stats.builds, 1);
    assert_eq!(scheduler.stats.submissions, 1);
    assert_eq!(scheduler.stats.idle_frames, 1);
}

#[test]
fn fixture_scene_tiles_pin_share_pixels_and_evict_only_stale_generations() {
    let state = fixture_state();
    let scene = state.build_scene();
    let (_, plan) = state.coverage_plan_for(viewport());
    assert!(!plan.tiles.is_empty());
    assert!(plan.tiles.iter().all(|tile| {
        tile.width > 0
            && tile.height > 0
            && tile.width <= MAX_TILE_DIM
            && tile.height <= MAX_TILE_DIM
            && tile.mask.len() == usize::from(tile.width) * usize::from(tile.height)
            && tile.digest == mask_digest(tile.width, tile.height, &tile.mask)
    }));

    let total_bytes: usize = plan.tiles.iter().map(|tile| tile.mask.len()).sum();
    assert!(total_bytes <= ATLAS_MAX_BYTES, "fixture scene exceeds 1 MiB atlas budget");

    let mut atlas = CoverageAtlas::new();
    atlas.begin_frame(1);
    for tile in &plan.tiles {
        assert_eq!(atlas.insert_or_pin(tile), Ok(()));
    }
    assert_eq!(atlas.used_bytes(), total_bytes);
    assert_eq!(atlas.len(), plan.tiles.len());
    assert!(atlas.used_bytes() <= atlas.max_bytes());
    assert_eq!(atlas.stats.inserts, plan.tiles.len() as u64);

    // Scene oracle pixels are the same pixels pinned in the shared atlas.
    for inst in scene.instructions.iter().filter(|inst| inst.tile.is_some()) {
        let key = inst.tile.unwrap();
        let entry = atlas.get(&key).expect("scene tile pinned in atlas");
        assert_eq!(entry.mask, inst.mask);
        assert_eq!(entry.digest, inst.mask_digest.unwrap());
        assert_eq!((entry.width, entry.height), inst.tile_size.unwrap());
        assert_eq!(entry.generation, 1);
        assert!(atlas.is_current_frame_pinned(&key));
    }

    // Next complete frame pins the same tiles without reallocating.
    atlas.begin_frame(2);
    for tile in &plan.tiles {
        assert_eq!(atlas.insert_or_pin(tile), Ok(()));
    }
    assert_eq!(atlas.used_bytes(), total_bytes);
    assert_eq!(atlas.stats.pins, plan.tiles.len() as u64);
    assert_eq_generation(&atlas, &plan.tiles, 2);

    // An exactly-full current frame rejects extra tiles rather than evicting pinned ones.
    let mut tight = CoverageAtlas::with_limit(total_bytes);
    tight.begin_frame(1);
    for tile in &plan.tiles {
        assert_eq!(tight.insert_or_pin(tile), Ok(()));
    }
    tight.begin_frame(2);
    for tile in &plan.tiles {
        assert_eq!(tight.insert_or_pin(tile), Ok(()));
    }
    let synthetic = synthetic_tile(&plan.tiles[0], 999);
    assert_eq!(tight.insert_or_pin(&synthetic), Err(AtlasInsertError::BudgetExhausted));
    for tile in &plan.tiles {
        assert!(tight.is_current_frame_pinned(&tile.key), "current-frame tile was evicted");
        assert!(tight.contains(&tile.key));
    }
    assert!(!tight.contains(&synthetic.key));

    // Once the frame advances, stale-generation tiles may be LRU evicted.
    tight.begin_frame(3);
    assert_eq!(tight.insert_or_pin(&synthetic), Ok(()));
    assert!(tight.is_current_frame_pinned(&synthetic.key));
    assert!(!tight.contains(&plan.tiles[0].key), "oldest stale tile must be evicted");
    assert_eq!(
        tight.used_bytes(),
        total_bytes - plan.tiles[0].mask.len() + synthetic.mask.len(),
        "budget remains bounded after eviction"
    );
    assert!(tight.used_bytes() <= tight.max_bytes());
    assert_eq!(tight.stats.evictions, 1);

    let stale_remaining = plan.tiles.len() - 1;
    assert_eq!(tight.evict_stale(), stale_remaining);
    assert!(tight.contains(&synthetic.key), "current-frame synthetic tile stays pinned");
    let synthetic_bytes = synthetic.mask.len();
    assert_eq!(tight.used_bytes(), synthetic_bytes);
    assert_eq!(tight.len(), 1);

    tight.begin_frame(4);
    assert_eq!(tight.evict_stale(), 1);
    assert!(tight.is_empty());
    assert_eq!(tight.used_bytes(), 0);
}

fn assert_eq_generation(atlas: &CoverageAtlas, tiles: &[GeneratedTile], generation: u64) {
    for tile in tiles {
        assert_eq!(atlas_entry_generation(atlas, &tile.key), generation);
    }
}

fn atlas_entry_generation(atlas: &CoverageAtlas, key: &TileKey) -> u64 {
    atlas.get(key).map_or(0, |entry| entry.generation)
}

fn synthetic_tile(base: &GeneratedTile, node: u32) -> GeneratedTile {
    let width = 8;
    let height = 8;
    let mask = vec![128u8; usize::from(width) * usize::from(height)];
    let digest = mask_digest(width, height, &mask);
    GeneratedTile {
        key: TileKey {
            kind: TileKind::NodeMask,
            owner: TileOwner::Node(node),
            tile_x: base.key.tile_x,
            tile_y: base.key.tile_y,
        },
        bounds: Rectangle::from_coords(0, 0, i32::from(width), i32::from(height)),
        width,
        height,
        mask,
        digest,
    }
}

/// What `coverage_plan_for` must answer whatever its cache holds: the plan
/// built from the state's own requests, with no cache in the way.
fn independent_plan(
    state: &MeshVizState,
    viewport: Rectangle,
) -> meshviz::layout::GraphCoveragePlan {
    use meshviz::layout::{EdgeCurveRequest, NodeMaskRequest, build_coverage_plan};

    let (geometry, _) = state.coverage_plan_for(viewport);
    let snapshot = state.layout_snapshot_for(geometry.canvas);
    let curves: Vec<EdgeCurveRequest> = snapshot
        .edges
        .iter()
        .map(|(key, edge)| EdgeCurveRequest {
            key: *key,
            curve: edge.curve,
            halo: state.graph.edge(key).is_some_and(|sample| sample.halo_active()),
            core_radius_px: 2,
            halo_radius_px: 7,
        })
        .collect();
    let nodes: Vec<NodeMaskRequest> = snapshot
        .nodes
        .iter()
        .map(|(id, center)| NodeMaskRequest { id: *id, center: *center, radius_px: 5 })
        .collect();
    build_coverage_plan(&curves, &nodes, geometry.canvas)
}

#[test]
fn a_reused_coverage_plan_is_always_the_one_the_state_calls_for() {
    use meshviz::layout::{EDGE_FLAG_REKEYING, EdgeSample};

    let mut state = fixture_state();
    let viewports = [
        viewport(),
        Rectangle::from_coords(0, 0, 640, 480),
        Rectangle::from_coords(-20, -20, 900, 700),
    ];
    for viewport in viewports {
        for _ in 0..3 {
            let (_, plan) = state.coverage_plan_for(viewport);
            assert_eq!(plan, independent_plan(&state, viewport));
        }
    }

    // A selection is no input of the plan.
    let (_, before) = state.coverage_plan_for(viewport());
    state.select_edge(state.graph.edges.keys().next().copied());
    let (_, selected) = state.coverage_plan_for(viewport());
    assert_eq!(selected, before);
    assert_eq!(selected, independent_plan(&state, viewport()));

    // Steps of the layout move the nodes: each frame's plan and scene are the state's.
    for _ in 0..5 {
        state.layout.step(&state.graph);
        let (_, plan) = state.coverage_plan_for(viewport());
        assert_eq!(plan, independent_plan(&state, viewport()));
        assert_eq!(state.build_scene_for(viewport()), state.build_scene_for(viewport()));
    }

    // A new edge with its own flags.
    let mut rekeying = EdgeSample::fixture(1, 9, 2, 4);
    rekeying.flags = EDGE_FLAG_REKEYING;
    state.insert_edge(rekeying);
    let (_, grown) = state.coverage_plan_for(viewport());
    assert_eq!(grown, independent_plan(&state, viewport()));
    assert!(grown.total_segments > before.total_segments, "the new edge adds its curve");

    // The public fields can change under the cache.
    state.clear_graph();
    let (_, empty) = state.coverage_plan_for(viewport());
    assert_eq!(empty, independent_plan(&state, viewport()));
    assert!(empty.tiles.is_empty());
}
