#![forbid(unsafe_code)]

use meshviz::layout::{
    EdgeSample, GraphModel, EDGE_FLAG_DEGRADED, EDGE_FLAG_RBAC_SHAPING,
};
use meshviz::view::{MeshVizState, MockPresenter, SceneScheduler};
use r9_draw::Rectangle;

fn fixture_state() -> MeshVizState {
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

    let mut state =
        MeshVizState::new(graph, Rectangle::from_coords(0, 0, 960, 600));
    state.select_edge(Some(heavy_key));
    state
}

fn main() {
    let state = fixture_state();
    let mut scheduler = SceneScheduler::new();
    let mut presenter = MockPresenter::new();
    scheduler.request_frame();
    let frame_id = scheduler
        .run_frame_with_presenter(&state, &mut presenter)
        .expect("scheduled fixture frame");
    let scene = presenter.frames.first().expect("presented scene");

    println!("meshviz fixture shell");
    println!(
        "frame={frame_id} presentations={} instructions={} digest={:016x}",
        presenter.present_count,
        scene.len(),
        scene.oracle_digest()
    );
    print!("{}", scene.oracle_summary());

    let idle = scheduler.run_frame_with_presenter(&state, &mut presenter);
    println!(
        "idle: submitted={} presentations={} builds={} submissions={}",
        idle.is_some(),
        presenter.present_count,
        scheduler.stats.builds,
        scheduler.stats.submissions
    );
}
