#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use meshviz::collector::{
    CancelReason, Collector, FixtureScript, FixtureTransport, PeerTarget, TelemetryBudget,
};
use meshviz::layout::{
    EdgeKey, EdgeSample, GraphModel, EDGE_FLAG_DEGRADED, EDGE_FLAG_RBAC_SHAPING,
};
use meshviz::view::{
    evaluate_visibility, parse_active_vdesk, parse_vdesk_map_window, parse_wctl_state,
    parse_winid, MeshVizApp, MeshVizState, VisibilityInputs, PrimitiveRole,
};
use crypto::identity::Uid;
use meshviz::wire::{EdgeFlags, MeshEdgeStatWire, OwnerKind};
use r9_draw::Rectangle;
use r9_gpui::text::TextPainter;
use r9_gpui::{
    Prepaint, R9Display, R9Window, WsysBackend, WsysHandle, WindowRequest,
};

#[derive(Default)]
struct MockWsys {
    next_id: Cell<u32>,
    commands: RefCell<Vec<String>>,
}

impl WsysBackend for MockWsys {
    fn create_window(&self, request: &WindowRequest) -> io::Result<WsysHandle> {
        let id = self.next_id.get().max(1);
        self.next_id.set(id + 1);
        Ok(WsysHandle {
            id,
            rect: request.rect,
            wctl: PathBuf::from(format!("/dev/wsys/{id}/wctl")),
        })
    }

    fn query_rect(&self, _window_id: u32) -> io::Result<Rectangle> {
        Ok(Rectangle::from_coords(0, 0, 960, 600))
    }

    fn write_wctl(&self, _window_id: u32, command: &str) -> io::Result<()> {
        self.commands.borrow_mut().push(command.to_owned());
        Ok(())
    }

    fn close_window(&self, _window_id: u32) {}

    fn read_snarf(&self) -> io::Result<String> {
        Ok(String::new())
    }

    fn write_snarf(&self, _text: &str) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct RecordingSurface {
    fills: Cell<usize>,
    flushes: Cell<usize>,
}

impl r9_gpui::SoftwareSurface for RecordingSurface {
    fn fill_rect(&self, _rect: Rectangle, _color: r9_draw::Color) -> io::Result<()> {
        self.fills.set(self.fills.get() + 1);
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.flushes.set(self.flushes.get() + 1);
        Ok(())
    }
}

fn viewport() -> Rectangle {
    Rectangle::from_coords(0, 0, 960, 600)
}

fn fixture_state() -> MeshVizState {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(1, "local");
    graph.add_node(2, "alpha");
    graph.add_node(3, "beta");
    let mut shaping = EdgeSample::fixture(1, 1, 1, 2);
    shaping.srtt_us = 500;
    shaping.min_rtt_us = 390;
    shaping.rttvar_us = 40;
    shaping.feedback_scale_q8 = 191;
    shaping.flags = EDGE_FLAG_RBAC_SHAPING;
    let key = graph.insert_edge(shaping);
    let mut degraded = EdgeSample::fixture(1, 2, 1, 3);
    degraded.flags = EDGE_FLAG_DEGRADED;
    graph.insert_edge(degraded);
    let mut state = MeshVizState::new(graph, viewport());
    state.select_edge(Some(key));
    state
}

fn test_window() -> (R9Window, Rc<RecordingSurface>, Rc<MockWsys>) {
    let surface = Rc::new(RecordingSurface::default());
    let backend = Rc::new(MockWsys::default());
    let surface_dyn: Rc<dyn r9_gpui::SoftwareSurface> = Rc::clone(&surface) as _;
    let backend_dyn: Rc<dyn WsysBackend> = Rc::clone(&backend) as _;
    let display = R9Display::with_scale(1, viewport(), 1.0);
    let window = R9Window::new(1, display, backend_dyn, surface_dyn, None);
    (window, surface, backend)
}

fn row(conv: u32, peer_tag: u8) -> MeshEdgeStatWire {
    MeshEdgeStatWire {
        conv_id: conv,
        peer_node_id: [peer_tag; 16],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 0x07,
        state_flags: EdgeFlags::RBAC_SHAPING,
        window_ms: 960,
        hop_count_est: 1,
        feedback_scale_q8: 255,
        rx_bps: 10_000_000,
        tx_bps: 10_000_000,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        inflight_bytes: 2048,
        drop_count: 0,
        policy_seq: 1,
    }
}

fn target(reporter: u32, conv: u32, endpoints: (u32, u32)) -> PeerTarget {
    PeerTarget::new(
        reporter,
        conv,
        endpoints,
        format!("/net/mesh/{conv}/stats"),
        format!("tcp!node{reporter}!mesh"),
    )
    .with_identity(1, 1000, 1)
}

fn visible_inputs() -> VisibilityInputs<'static> {
    VisibilityInputs {
        winid: Some("7\n"),
        wctl: Some("0 0 960 600 current visible\n"),
        vdesk: Some("1 local * 1 - main\n2 local - 0 - desk2\n"),
        vdeskmap: Some("screen 960 600\nwin 7 1 0 0 960 600 1\n"),
    }
}

#[test]
fn layout_prepaint_complete_scene_uses_text_hitboxes_and_draws_once() {
    let state = fixture_state();
    let layout = state.frame_layout();
    assert_eq!(layout.screen, viewport());
    assert!(!layout.layers.is_empty());
    assert!(layout.layers.iter().any(|layer| !layer.hitboxes.is_empty()));
    assert!(layout.layers.iter().any(|layer| {
        layer
            .content
            .iter()
            .any(|content| matches!(content, r9_gpui::LayoutContent::Text(_)))
    }));

    let painter = TextPainter::new();
    let prepainted = Prepaint::new(&layout)
        .with_text_painter(&painter)
        .build()
        .expect("prepaint complete layout");
    assert!(!prepainted.hitboxes().is_empty());
    assert!(prepainted.stats().text_items >= 3);
    assert!(prepainted.stats().text_glyphs > 0);
    assert!(prepainted.hit_test(0, 0).is_none());
    assert!(prepainted.scene().primitives().iter().any(|primitive| matches!(
        primitive,
        r9_gpui::ScenePrimitive::MonochromeSprite(_)
    )));

    let (window, surface, _backend) = test_window();
    let mut app = MeshVizApp::fixture(state);
    let painter = TextPainter::new();
    let first = app
        .render_frame(&window, &painter)
        .expect("first frame")
        .expect("scheduled frame");
    assert!(first.software);
    assert_eq!(app.frames_presented, 1);
    assert_eq!(app.last_frame_sequence, Some(1));
    assert!(surface.fills.get() > 0);
    assert!(surface.flushes.get() > 0);
    let fills_after_first = surface.fills.get();
    let flushes_after_first = surface.flushes.get();
    assert!(painter.visible_text().contains("Mesh Telemetry"));
    assert!(painter.visible_text().contains("Inspector"));

    assert!(
        app.render_frame(&window, &painter)
            .expect("idle frame")
            .is_none()
    );
    assert_eq!(app.frames_presented, 1);
    assert_eq!(surface.fills.get(), fills_after_first, "idle frame must not draw");
    assert_eq!(surface.flushes.get(), flushes_after_first);

    app.request_frame();
    let second = app
        .render_frame(&window, &painter)
        .expect("second frame")
        .expect("rescheduled frame");
    assert!(second.software);
    assert_eq!(app.frames_presented, 2);
    assert_eq!(app.last_frame_sequence, Some(2));
    assert!(surface.fills.get() > fills_after_first);
    assert!(surface.flushes.get() > flushes_after_first);
}

#[test]
fn quiescence_parses_actual_winid_wctl_and_vdesk_state_fail_closed() {
    assert_eq!(parse_winid("7\n"), Some(7));
    assert_eq!(parse_winid("win 12\n"), Some(12));
    assert_eq!(parse_winid("nope"), None);
    assert_eq!(
        parse_wctl_state("0 0 960 600 current visible\n"),
        Some(meshviz::view::WctlState { focused: true, visible: true })
    );
    assert_eq!(
        parse_wctl_state("0 0 0 0 current visible\n"),
        Some(meshviz::view::WctlState { focused: true, visible: false }),
        "collapsed geometry is not visible"
    );
    assert_eq!(parse_active_vdesk("1 local - 1 - main\n2 local * 0 - desk2\n"), Some(2));
    assert_eq!(
        parse_vdesk_map_window("screen 960 600\nwin 7 1 0 0 960 600 1\n", 7),
        Some((1, true))
    );

    let visible = evaluate_visibility(&visible_inputs());
    assert!(!visible.quiesced);
    assert!(visible.visible);
    assert!(visible.active_vdesk);
    assert!(visible.focused);
    assert_eq!(visible.window_id, Some(7));

    let hidden = VisibilityInputs {
        wctl: Some("0 0 960 600 current hidden\n"),
        ..visible_inputs()
    };
    assert!(evaluate_visibility(&hidden).quiesced);

    let inactive = VisibilityInputs {
        vdesk: Some("1 local - 1 - main\n2 local * 1 - desk2\n"),
        ..visible_inputs()
    };
    let inactive_decision = evaluate_visibility(&inactive);
    assert!(inactive_decision.quiesced);
    assert!(!inactive_decision.active_vdesk);

    let missing = VisibilityInputs {
        wctl: None,
        ..visible_inputs()
    };
    assert!(evaluate_visibility(&missing).quiesced);
    let missing_vdesk = VisibilityInputs {
        vdeskmap: None,
        ..visible_inputs()
    };
    assert!(evaluate_visibility(&missing_vdesk).quiesced);
}

#[test]
fn app_quiescence_actively_cancels_inflight_and_suppresses_resume_bursts() {
    let mut transport = FixtureTransport::new();
    let peer = target(7, 1, (7, 8));
    let mut script = FixtureScript::r9ms(&[row(1, 0x22)]);
    script.pending_ms = 10_000;
    script.retransmit_every_ms = 100;
    script.close_bytes = 28;
    transport.set_script(peer.key(), script);
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let mut app = MeshVizApp::new(fixture_state(), collector_by_ref(&mut collector), Box::new(transport));
    app.add_peer(peer, 0).expect("add peer");
    app.tick(0);
    assert_eq!(app.collector.stats.probes_submitted, 1);
    app.tick(1);
    app.tick(200);
    assert_eq!(app.collector.stats.probes_submitted, 1, "single flight");

    let hidden = VisibilityInputs {
        wctl: Some("0 0 960 600 current hidden\n"),
        ..visible_inputs()
    };
    let decision = evaluate_visibility(&hidden);
    assert!(decision.quiesced);
    assert!(app.apply_visibility(decision, 10));
    assert_eq!(app.collector.stats.cancellations, 1);
    let log = app
        .collector
        .cancellation_log()
        .back()
        .expect("cancellation log")
        .clone();
    assert_eq!(log.reason, CancelReason::Quiesce);
    assert!(log.acknowledged_at_ms <= 10 + 250);
    assert!(log.pre_ack_wire_bytes > 0);
    assert_eq!(log.teardown_close_bytes, 28);
    assert_eq!(log.emissions_after_ack, 0);
    let submitted_at_ack = app.collector.stats.probes_submitted;
    for now in [1_000u64, 2_000, 5_000, 10_000] {
        app.tick(now);
    }
    assert_eq!(
        app.collector.stats.probes_submitted, submitted_at_ack,
        "quiesced collector emits no requests or timers"
    );

    let resumed = evaluate_visibility(&visible_inputs());
    assert!(!resumed.quiesced);
    assert!(app.apply_visibility(resumed, 20_000));
    app.tick(20_000);
    assert_eq!(app.collector.stats.probes_submitted, submitted_at_ack + 1);
    assert!(app.collector.pop_completion().is_none(), "no stale completion after cancellation");
}

fn collector_by_ref(collector: &mut Collector) -> Collector {
    std::mem::replace(collector, Collector::new())
}

#[test]
fn app_tick_drives_collector_lifecycle_into_retained_graph_and_selection() {
    let mut transport = FixtureTransport::new();
    let peer = target(7, 1, (7, 8));
    let key = peer.key();
    transport.set_script(key.clone(), FixtureScript::r9ms(&[row(1, 0x22)]));
    let collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let mut app = MeshVizApp::new(MeshVizState::empty(viewport()), collector, Box::new(transport));
    app.add_peer(peer, 0).expect("add peer");
    let mut now = 0u64;
    for _ in 0..64 {
        app.tick(now);
        if app.collector.stats.snapshots_completed > 0 && app.collector.stats.pages_read >= 1 {
            break;
        }
        now += 1;
    }
    assert_eq!(app.state.graph.edges.len(), 1);
    let edge_key = EdgeKey::new(7, 1, 7, 8);
    assert!(app.state.graph.edges.contains_key(&edge_key));
    let scene = app.state.build_scene();
    assert!(scene.has_role(PrimitiveRole::EdgeCore));
    assert!(scene.has_role(PrimitiveRole::ShapingHalo));
    assert!(!scene.has_role(PrimitiveRole::InspectorText));
    let geometry = meshviz::view::chrome_geometry(viewport());
    let snapshot = app.state.layout_snapshot_for(geometry.canvas);
    let curve = snapshot.edges.get(&edge_key).expect("edge curve").curve;
    let point = (
        (curve.p0.x + 2 * curve.ctrl.x + curve.p1.x) / 4,
        (curve.p0.y + 2 * curve.ctrl.y + curve.p1.y) / 4,
    );
    assert_eq!(app.state.hit_test_edge(point.0, point.1), Some(edge_key));
    assert!(app.handle_click(point.0, point.1));
    assert_eq!(app.state.selected_edge, Some(edge_key));
    assert!(app.state.selected_inspector().is_some());
    assert!(app.pipeline.has_pending());
    let selected_scene = app.state.build_scene();
    assert!(selected_scene.has_role(PrimitiveRole::InspectorSelection));
    assert!(selected_scene.has_role(PrimitiveRole::InspectorText));
    // Removing the reporter removes its samples, and the next tick prunes the
    // retained graph and clears the stale selection.
    app.collector.remove_peer(app.transport.as_mut(), &key, now + 1);
    app.tick(now + 2);
    assert!(app.state.graph.edges.is_empty());
    assert_eq!(app.state.selected_edge, None);
    let empty = app.state.build_scene();
    assert!(!empty.has_role(PrimitiveRole::InspectorSelection));
    assert!(!empty.has_role(PrimitiveRole::InspectorText));
    assert!(empty.has_role(PrimitiveRole::Chrome));
    assert_eq!(app.collector.samples_len(), 0);
    assert!(app.collector.cancellation_log().is_empty());
}

